use crate::api::source::remote_provider_adapter_with_root;
use crate::db;
use crate::reader::{blocking_request_governor, RequestPriority};
use crate::remote_scan::adapter::RemoteScanError;
use crate::remote_scan::cover_state::CoverJobUpsertCause;
use crate::remote_scan::engine::{
    CancellationToken, CommittedDirectory, CoverTask, RemoteScanEngine, RetryPolicy,
    ScanCommitSink, ScanDirectoryTask,
};
use crate::remote_scan::model::{
    classify, normalize_path, RemoteAssetKind, RemoteEntry, RemoteScanMode, RemoteScanState,
    RemoteScanStatus,
};
use crate::remote_scan::persistence;
use crate::source::ByteSource;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use sha2::Digest;
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct RemoteScanJobDto {
    pub job_id: String,
    pub source_id: String,
    pub status: String,
    pub mode: String,
    pub generation: i64,
}

#[derive(Debug, Clone)]
pub struct RemoteScanStatusDto {
    pub source_id: String,
    pub status: String,
    pub mode: String,
    pub generation: i64,
    pub checkpoint: Option<String>,
    pub last_success_at: Option<i64>,
    pub error_code: Option<String>,
    pub processed: u64,
    pub total: u64,
    /// Directory discovery phase is intentionally separate from cover
    /// readiness.  `processed/total` remain for old clients only.
    pub listing_phase: String,
    pub directories_checked: u64,
    pub discovered_books: u64,
    pub discovery_complete: bool,
    pub ready_books: u64,
    pub active_books: u64,
    pub pending_books: u64,
    pub retry_books: u64,
    pub blocked_books: u64,
    pub unsupported_books: u64,
    pub failed_books: u64,
    /// P1-F：`ready` **且字节真的可用**的漫画数（缓存/文件系统校验，锁外计算）。
    pub available_books: u64,
    /// P1-F：等待中的漫画数 = pending + retry + stale-ready + no-job。
    pub waiting_books: u64,
    /// P1-F：真实未知 durable state 的漫画数（默认 0；不变量违例也会在此显式暴露）。
    pub other_books: u64,
    pub view_revision: i64,
    /// Source-level scan state machine (SCANNING / PAUSED / WAITING_RETRY /
    /// PARTIAL / ENUMERATED / VERIFIED / BLOCKED).  `None` for databases
    /// that never ran the P1 state machine.
    pub source_state: String,
    /// Unix ms before which a WAITING_RETRY scan will not continue (0 none).
    pub retry_not_before: Option<i64>,
    /// Directories that failed permanently in the current logical scan.
    pub failed_directories: u64,
    /// Directories waiting for a retry in the current logical scan.
    pub waiting_directories: u64,
}

#[derive(Clone)]
struct StartConfig {
    source_type: String,
    source_id: String,
    session: u64,
    root_path: String,
    mode: String,
    initial_listing_json: Option<String>,
    force_recheck: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitialListingEntry {
    name: String,
    path: String,
    logical_path: Option<String>,
    is_dir: bool,
    size: Option<u64>,
    mtime: Option<i64>,
}

#[flutter_rust_bridge::frb(ignore)]
fn initial_scan_path(configured_root: &str) -> String {
    normalize_path(configured_root)
}

#[flutter_rust_bridge::frb(ignore)]
fn parse_initial_listing(
    listing_json: Option<&str>,
) -> std::result::Result<Option<Vec<(RemoteEntry, String)>>, String> {
    let Some(listing_json) = listing_json.filter(|json| !json.trim().is_empty()) else {
        return Ok(None);
    };
    let entries: Vec<InitialListingEntry> = serde_json::from_str(listing_json)
        .map_err(|_| "invalid initial remote listing".to_string())?;
    Ok(Some(
        entries
            .into_iter()
            .map(|entry| {
                let logical_path = entry.logical_path.unwrap_or_else(|| entry.path.clone());
                let remote = RemoteEntry {
                    name: entry.name.clone(),
                    logical_path,
                    provider_path: Some(entry.path.clone()),
                    is_dir: entry.is_dir,
                    size: entry.size,
                    mtime: entry.mtime,
                    asset_kind: classify(&entry.name, entry.is_dir),
                };
                (remote, entry.path)
            })
            .collect(),
    ))
}

struct ScanJob {
    job_id: String,
    config: StartConfig,
    status: Mutex<RemoteScanStatusDto>,
    token: CancellationToken,
    completion: Arc<ScanCompletion>,
    control: Mutex<()>,
}

#[flutter_rust_bridge::frb(ignore)]
#[derive(Default)]
struct ScanCompletion {
    // None: still running; Some(true): exited normally; Some(false): panicked.
    state: Mutex<Option<bool>>,
    changed: Condvar,
}

impl ScanCompletion {
    fn wait(&self, timeout: Duration) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "scan completion unavailable")?;
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |s| s.is_none())
            .map_err(|_| "scan completion unavailable")?;
        match *state {
            Some(true) => Ok(()),
            Some(false) => Err("scan worker failed before stop confirmation".into()),
            None => Err("scan stop not confirmed before timeout".into()),
        }
    }
}

struct ScanCompletionGuard(Arc<ScanCompletion>);
impl Drop for ScanCompletionGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            *state = Some(!std::thread::panicking());
            self.0.changed.notify_all();
        }
    }
}

fn jobs() -> &'static Mutex<HashMap<String, Arc<ScanJob>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<ScanJob>>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[flutter_rust_bridge::frb(ignore)]
#[derive(Default)]
struct CoverWorkerState {
    workers: HashMap<String, bool>,
    exit_barrier: bool,
    exit_barrier_tokens: HashSet<u64>,
    ended_exit_barrier_through: u64,
    deferred_wakes: HashSet<(String, u64)>,
}

/// 同一书源同时运行的封面 worker 槽位数。
///
/// 单 worker 会被「取直链 2 r/s 门控 + CDN Range 网络延迟」串行放大：一张封面
/// 要 1~2 秒，一顿海报墙要十几分钟。两个槽位可在门控允许的速率内重叠 CDN
/// 请求与解码，同时仍受 provider 预算 / CDN 在途上限与阅读让路保护约束。
const COVER_WORKERS_PER_SOURCE: usize = 2;

impl CoverWorkerState {
    fn admit_wake_key(&mut self, source_id: &str, session: u64) -> Option<String> {
        if self.exit_barrier {
            self.deferred_wakes.insert((source_id.to_string(), session));
            return None;
        }
        let base = format!("{source_id}:{session}");
        for slot in 1..=COVER_WORKERS_PER_SOURCE {
            let worker_key = if slot == 1 {
                base.clone()
            } else {
                format!("{base}#{slot}")
            };
            if !self.workers.contains_key(&worker_key) {
                self.workers.insert(worker_key.clone(), true);
                return Some(worker_key);
            }
        }
        None
    }

    #[cfg(test)]
    fn admit_wake(&mut self, source_id: &str, session: u64) -> bool {
        self.admit_wake_key(source_id, session).is_some()
    }

    fn begin_exit_barrier(&mut self, request_id: u64) -> bool {
        if request_id == 0 || request_id <= self.ended_exit_barrier_through {
            return false;
        }
        self.exit_barrier_tokens.insert(request_id);
        self.exit_barrier = true;
        cover_worker_set_is_active(&self.workers)
    }

    fn end_exit_barrier(&mut self, request_id: u64) -> HashSet<(String, u64)> {
        self.ended_exit_barrier_through = self.ended_exit_barrier_through.max(request_id);
        self.exit_barrier_tokens.remove(&request_id);
        self.exit_barrier = !self.exit_barrier_tokens.is_empty();
        if self.exit_barrier {
            HashSet::new()
        } else {
            std::mem::take(&mut self.deferred_wakes)
        }
    }
}

fn cover_workers() -> &'static Mutex<CoverWorkerState> {
    static WORKERS: OnceLock<Mutex<CoverWorkerState>> = OnceLock::new();
    WORKERS.get_or_init(|| Mutex::new(CoverWorkerState::default()))
}

fn cover_workers_changed() -> &'static Condvar {
    static CHANGED: OnceLock<Condvar> = OnceLock::new();
    CHANGED.get_or_init(Condvar::new)
}

struct CoverWorkerGuard(String);

impl Drop for CoverWorkerGuard {
    fn drop(&mut self) {
        remove_cover_worker(&self.0);
    }
}

fn remove_cover_worker(worker_key: &str) {
    cover_workers()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .workers
        .remove(worker_key);
    cover_workers_changed().notify_all();
}

fn set_cover_worker_active(worker_key: &str, active: bool) -> bool {
    let mut state = cover_workers()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if active && state.exit_barrier {
        return false;
    }
    if let Some(current) = state.workers.get_mut(worker_key) {
        *current = active;
    }
    cover_workers_changed().notify_all();
    true
}

fn cover_worker_set_is_active(workers: &HashMap<String, bool>) -> bool {
    workers.values().any(|active| *active)
}

fn source_has_cover_worker(workers: &HashMap<String, bool>, source_id: &str) -> bool {
    workers.keys().any(|key| {
        key.rsplit_once(':')
            .is_some_and(|(source, _)| source == source_id)
    })
}

fn visible_scan_status(status: &str, scan_confirmed: bool, _cover_active: bool) -> &str {
    // 目录扫描 worker 结束后就暴露终态；封面补齐是独立阶段（进度/状态单独查询），
    // 不再把 complete/degraded/failed 伪装成 running，避免自动扫描被封面队列长期占住。
    if scan_confirmed {
        return status;
    }
    match status {
        "paused" => "pausing",
        "cancelled" => "cancelling",
        "complete" | "completed" | "succeeded" | "degraded" | "failed" => "running",
        _ => status,
    }
}

fn existing_worker_blocks_start(status: &str, resume: bool, confirmed: bool) -> bool {
    !confirmed && (resume || status != "running")
}

fn wait_for_source_workers(job: &ScanJob, timeout: Duration) -> Result<(), String> {
    let started = Instant::now();
    job.completion.wait(timeout)?;
    let remaining = timeout.saturating_sub(started.elapsed());
    wait_for_cover_workers(&job.config.source_id, remaining)
}

fn wait_for_cover_workers(source_id: &str, timeout: Duration) -> Result<(), String> {
    let workers = cover_workers()
        .lock()
        .map_err(|_| "cover worker state unavailable")?;
    let (workers, _) = cover_workers_changed()
        .wait_timeout_while(workers, timeout, |set| {
            source_has_cover_worker(&set.workers, source_id)
        })
        .map_err(|_| "cover worker state unavailable")?;
    if source_has_cover_worker(&workers.workers, source_id) {
        Err("cover worker stop not confirmed before timeout".into())
    } else {
        Ok(())
    }
}

/// Wake the durable cover queue for a source.  A source has at most one
/// worker process in this address space; individual jobs are still leased in
/// SQLite so a scanner and a visible request cannot publish the same key
/// concurrently.  The worker exits when no due job remains.
pub(crate) fn wake_remote_cover_worker(source_id: String, session: u64) {
    if session == 0 || source_id.trim().is_empty() {
        return;
    }
    // Include the runtime session in the single-flight key.  A previous
    // session can be winding down after a token refresh; it must not prevent
    // the newly authenticated session from taking over the durable queue.
    let worker_key = {
        let mut state = cover_workers()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.admit_wake_key(&source_id, session)
    };
    let Some(worker_key) = worker_key else {
        return;
    };
    let cleanup_key = worker_key.clone();
    if std::thread::Builder::new()
        .spawn(move || {
            let _worker_guard = CoverWorkerGuard(worker_key.clone());
            run_remote_cover_worker(&source_id, session, &worker_key);
        })
        .is_err()
    {
        remove_cover_worker(&cleanup_key);
    }
}

/// Source-level 唤醒原语（P1-B）。
///
/// 调用方只需要**稳定的 source identity**，不需要持有或传播 runtime session
/// token —— token 由本函数从 `remote_scan_epoch` 解析。当前没有可用 session 时
/// 什么都不做（不伪造 session、不新建无权限 session、不做任何远程访问），
/// pending 工作保持持久化，等待后续 session/source attach 触发的下一次唤醒。
///
/// 复用既有 `wake_remote_cover_worker`：同一套 in-process single-flight、
/// 同一套「队空可退出、再有 pending 可重新启动」语义，不新建第二套 registry。
pub(crate) fn wake_cover_worker_for_source(source_id: &str) {
    let source_id = source_id.trim();
    if source_id.is_empty() {
        return;
    }
    // 联网开关关闭时不得产生新的网络工作；pending 保持持久化。
    if !current_cover_fetch_enabled() {
        return;
    }
    let token = {
        let Ok(conn) = db::get().lock() else {
            return;
        };
        match crate::remote_scan::cover_store::resolve_cover_wake_session(
            &conn,
            source_id,
            db::now_ms(),
        ) {
            Ok(token) => token,
            Err(_) => None,
        }
    };
    // 没有可用 session：不伪造 session、不新建无权限 session、不做任何远程访问。
    let Some(token) = token else {
        return;
    };
    wake_remote_cover_worker(source_id.to_string(), token);
}

/// 属于**部署 / 策略上限**类、修好之后本应能补上的封面原因码（可获得 6h 长期补偿）。
/// 与 [`COVER_REASONS`] 的包含关系有单测守住，新增码时不会静默漂移。
const COVER_RETRYABLE_REASONS: [&str; 6] = [
    COVER_REASON_NATIVE_LIB_MISSING,
    COVER_REASON_BYTES_LIMIT,
    COVER_REASON_PDF_BYTES_LIMIT,
    COVER_REASON_PIXELS,
    COVER_REASON_PARTIAL_DECODE,
    // 预算中止的**根因是"打开归档太贵"**（`zip` 按条目读 local header）。
    // 第 62 轮落地封面快通道后，这类失败再试一次就能成（实测 2GB CBZ：
    // 192 次读被截断 → 8 次读 9 秒拿到封面），所以从"终态"改为"可重试"。
    COVER_REASON_READ_BUDGET,
];

/// 账号 / 会话级的 provider 子原因：会话恢复或限流解除后应当重试（进 long retry）。
/// 这些码由 `provider_failure_code` 产出（有单测守住"确实能产出"）。
const PROVIDER_RETRYABLE_CODES: [&str; 4] = [
    "provider:rateLimited",
    "provider:timeout",
    "provider:unauthorized",
    "provider:forbidden",
];

/// 长期补偿的 retryable 判定。
///
/// 基础集合不变（短退避那一个错误集合 `TransientNetwork | RateLimited`：短预算耗尽
/// `attempt >= 3` 后落入 `_ => Failed`，获得一次 6h 长期补偿）。② 起额外放行两类
/// **可修复的失败**——否则它们会被永久结案、永远不自愈：
///
/// * `Provider(message)` 归类为 rateLimited / timeout / unauthorized / forbidden
///   ⇒ 账号级或会话级原因，换个会话就该再试；
/// * `MalformedResponse(code)` 里属于**部署或策略上限**的码（原生库缺失、字节上限、
///   像素守卫、窗口截断）⇒ 用户修好部署（③-1 实测：Debug 构建缺 `pdfium.dll` 时
///   267 本 PDF 封面全灭）或调大上限后，这批封面应当能自动补上。
///
/// 仍然**只做固定枚举判定**，不做自由文本推断；`provider_failure_code` 本身也是
/// 枚举化分类（① 的安全子原因）。
fn long_retry_is_retryable(error: &RemoteScanError) -> bool {
    match error {
        RemoteScanError::TransientNetwork(_) | RemoteScanError::RateLimited { .. } => true,
        RemoteScanError::Provider(message) => {
            PROVIDER_RETRYABLE_CODES.contains(&provider_failure_code(message))
        }
        RemoteScanError::MalformedResponse(code) => {
            COVER_RETRYABLE_REASONS.contains(&code.as_str())
        }
        _ => false,
    }
}

/// `notify_source_session_ready` 的返回：只描述本次 reconciliation 做了什么。
#[derive(Debug, Default, Clone)]
pub struct RemoteCoverReconcileDto {
    /// 该 source 当前是否存在可信的 source/session 绑定。false 表示本次什么都没做。
    pub binding_available: bool,
    /// 被推进为可 claim 的长期补偿 job 数。
    pub compensation_promoted: u32,
    /// 因 auth/session blocker 解除而回到候选队列的 job 数。
    pub blocker_cleared: u32,
    /// 因 library 缺口而新建的 pending job 数。
    pub jobs_created: u32,
    /// 本次是否产生了可 claim 的工作（Rust 侧据此已复用 P1-B 的 worker wake）。
    pub claimable: bool,
    /// 是否因预算上限提前结束（剩余工作留给后续 session 事件）。
    pub truncated: bool,
}

/// **source-session lifecycle 事实通知**（P1-C）。
///
/// Dart 只报告一个它本来就掌握的事实：某个 source 已成功获得/更新为当前有效 session。
/// Dart **不**查 failed job、**不**算 6 小时、**不**改 retry state、**不**决定
/// unsupported/blocked、**不**决定 worker 是否启动 —— 这些全部由 Rust 拥有。
///
/// Rust 侧职责：
/// 1. 验证该 source/session 关系（source 必须存在）；
/// 2. 复用既有可信路径 `rebind_completed_generation_session`，让已完成的 generation
///    绑定到当前有效 session；
/// 3. 验证现在确实存在该 session 的绑定；**取不到就什么都不做**（不猜、不伪造）；
/// 4. 对该 source 执行 **bounded、source-scoped** 的 reconciliation；
/// 5. 如产生 claimable work，复用 P1-B 的 `wake_cover_worker_for_source`。
///
/// 幂等：重复通知不会重复生成 job、不会重复消耗长期补偿、不会重复 spawn consumer。
/// 本函数自身**不做任何 provider 网络请求**。
pub async fn notify_source_session_ready(
    source_id: String,
    session: u64,
) -> std::result::Result<RemoteCoverReconcileDto, String> {
    use crate::remote_scan::cover_store::{
        reconcile_cover_compensation_for_source_on, reconcile_missing_covers_for_source_on,
        ReconcileBudget,
    };
    let source_id = source_id.trim().to_string();
    if source_id.is_empty() {
        return Err("书源无效".into());
    }
    if session == 0 {
        return Err("登录状态已失效".into());
    }
    if crate::api::source::remote_session_is_registered(session) {
        remember_live_source_session(&source_id, session);
    }
    let mut report = RemoteCoverReconcileDto::default();
    // 联网开关关闭时不产生新的网络工作；durable 工作保留，等开关恢复后的下一次事件。
    if !current_cover_fetch_enabled() {
        return Ok(report);
    }
    let claimable = {
        let conn = db::get().lock().map_err(|error| error.to_string())?;
        let known: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM book_sources WHERE id=?1)",
                [&source_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if !known {
            return Err("书源不存在".into());
        }
        // 已完成 generation 重绑到当前 session（复用既有可信路径；非 complete 代际会被
        // 该函数自身拒绝，因此这里逐个尝试是安全的）。
        let generations: Vec<i64> = conn
            .prepare("SELECT generation FROM remote_scan_epoch WHERE source_id=?1 ORDER BY generation DESC")
            .map_err(|error| error.to_string())?
            .query_map([&source_id], |row| row.get(0))
            .map_err(|error| error.to_string())?
            .collect::<rusqlite::Result<Vec<i64>>>()
            .map_err(|error| error.to_string())?;
        for generation in generations {
            let _ = crate::remote_scan::persistence::rebind_completed_generation_session(
                &conn, &source_id, generation, session,
            );
        }
        // 验证绑定；拿不到可信绑定就什么都不做。
        let session_token = i64::try_from(session).map_err(|_| "登录状态已失效".to_string())?;
        let bound: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_scan_epoch
                                WHERE source_id=?1 AND session_token=?2 AND session_epoch<>'')",
                rusqlite::params![source_id, session_token],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if !bound {
            false
        } else {
            report.binding_available = true;
            let now = db::now_ms();
            let budget = ReconcileBudget::default();
            let compensation =
                reconcile_cover_compensation_for_source_on(&conn, &source_id, session, now, budget)
                    .map_err(|error| error.to_string())?;
            report.compensation_promoted = compensation.compensation_promoted as u32;
            report.blocker_cleared = compensation.blocker_cleared as u32;
            report.truncated = compensation.truncated;
            let spent = compensation.compensation_promoted + compensation.blocker_cleared;
            let remaining = budget.max_jobs.saturating_sub(spent);
            let mut missing_created = 0;
            if remaining > 0 {
                // 档位取**用户当前设置**（与卡片读状态用的是同一份映射）——
                // 写死常量会让"缺口补齐"永远补不到卡片看的那个档位（真机实测：
                // 设置 low 时每次会话事件造 64 条 340 档任务 + bump revision ⇒ 封面文案抖动）。
                let profile = cover_quality_profile_on(&conn);
                let gap = reconcile_missing_covers_for_source_on(
                    &conn,
                    &source_id,
                    session,
                    now,
                    ReconcileBudget {
                        max_jobs: remaining,
                        ..budget
                    },
                    &profile,
                )
                .map_err(|error| error.to_string())?;
                missing_created = gap.jobs_created;
                report.jobs_created = gap.jobs_created as u32;
                report.truncated = report.truncated || gap.truncated;
            }
            compensation.claimable_work || missing_created > 0
        }
    };
    report.claimable = claimable;
    if claimable {
        wake_cover_worker_for_source(&source_id);
    }
    // 诊断通道（第 55 轮）：让"自愈/重挂"在日志里可见（只有确实做了事才写一行，
    // 避免每次 UI 事件都刷屏）。`compensation_promoted` 含本轮新增的
    // "解析类终态失败重挂"（见 `cover_store` 的 (1b) 桶）。
    if report.compensation_promoted > 0 || report.blocker_cleared > 0 || report.jobs_created > 0 {
        crate::remote_scan::diag::note(&format!(
            "cover_reconcile source={} promoted={} cleared={} created={} truncated={} claimable={}",
            source_id,
            report.compensation_promoted,
            report.blocker_cleared,
            report.jobs_created,
            report.truncated,
            report.claimable
        ));
    }
    Ok(report)
}

/// RG-A / A-3：cover 失败后的**纯决策**（唯一来源）。
///
/// 契约（由本模块内 `#[cfg(test)]` 单元测试覆盖）：
///
/// * `429 + Retry-After` ⇒ **优先采用服务端值**（忽略本地指数退避）；
/// * `429` 无 `Retry-After` ⇒ 指数退避 `1s, 2s, 4s …`（cap = `2^10 s`）；
/// * `TransientNetwork` ⇒ **同一个**有界指数退避；
/// * `Forbidden` / 405 等**不在**该集合 ⇒ 绝不进入 retry bucket；
/// * `attempt >= 3`（既有阈值，**RG-A 不修改**）⇒ 落终态，交给 P1-C 长期补偿；
/// * **纯函数**：不触 DB、不 enqueue、不 wake、不 sleep、不读时钟。
///
/// `retry_after_ms` 是**相对延迟**；绝对时间（`next_attempt_at`）由调用方用
/// `db::now_ms()` 组合后落库，因此本函数不需要 `now_ms` 参数。
pub(crate) struct CoverFailureDecision {
    pub(crate) state: crate::remote_scan::cover_model::CoverJobState,
    pub(crate) error_code: Option<String>,
    pub(crate) retry_after_ms: Option<u64>,
}

pub(crate) fn cover_job_failure_decision(
    error: &RemoteScanError,
    attempt: i64,
) -> CoverFailureDecision {
    use crate::remote_scan::cover_model::CoverJobState;
    fn decide(
        state: CoverJobState,
        code: Option<String>,
        retry_after_ms: Option<u64>,
    ) -> CoverFailureDecision {
        CoverFailureDecision {
            state,
            error_code: code,
            retry_after_ms,
        }
    }
    match error {
        RemoteScanError::RangeUnavailable | RemoteScanError::Unsupported => decide(
            CoverJobState::Unsupported,
            Some(error_code(error).into()),
            None,
        ),
        RemoteScanError::Unauthorized | RemoteScanError::Forbidden => {
            decide(CoverJobState::Blocked, Some(error_code(error).into()), None)
        }
        RemoteScanError::TransientNetwork(_) | RemoteScanError::RateLimited { .. }
            if attempt < 3 =>
        {
            let retry_after = match error {
                RemoteScanError::RateLimited { retry_after_ms } => *retry_after_ms,
                _ => None,
            };
            decide(
                CoverJobState::RetryWait,
                Some(error_code(error).into()),
                retry_after.or(Some((1_i64 << attempt.clamp(0, 10)) as u64 * 1_000)),
            )
        }
        RemoteScanError::Cancelled => {
            decide(CoverJobState::Cancelled, Some("cancelled".into()), None)
        }
        _ => decide(CoverJobState::Failed, Some(error_code(error).into()), None),
    }
}

/// 薄适配：保持既有调用点签名与行为不变（决策唯一来源见上方纯函数）。
fn cover_job_failure_state(
    error: &RemoteScanError,
    attempt: i64,
) -> (
    crate::remote_scan::cover_model::CoverJobState,
    Option<String>,
    Option<u64>,
) {
    let decision = cover_job_failure_decision(error, attempt);
    (decision.state, decision.error_code, decision.retry_after_ms)
}

/// 扫描/预览创建**封面任务**时使用的 profile：跟随用户设置 `coverQuality`。
///
/// 第 79 轮续7（用户确认）：过去这里写死 `340x480@1`，而卡片按设置取图（"低" =
/// `170x240@1`）⇒ 真机实测 586 本 PDF 里 340 档 ready 142 本、170 档只有 **42** 本 ——
/// 扫描辛苦抓回来的封面，卡片一张都用不上（要么占位、要么靠跨档回退凑）。
///
/// 档位映射与 Dart `CoverQuality.size`（`app/lib/store/models.dart`）保持一致；
/// 未保存或未知值与 Flutter 的 CoverQuality.low 一致，历史中档缓存仍可复用。
pub(crate) fn cover_quality_profile_on(conn: &rusqlite::Connection) -> String {
    let quality: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key='coverQuality' AND deleted=0",
            [],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    match quality.as_deref().map(str::trim) {
        Some("medium") => crate::remote_scan::cover_store::DEFAULT_COVER_PROFILE.to_string(),
        Some("high") => "510x720@1".to_string(),
        _ => "170x240@1".to_string(),
    }
}

/// Reuse only the same version and selection. The cached pixels are already cropped.
fn local_cover_for_job(
    key: &crate::remote_scan::cover_model::CoverJobKey,
) -> Option<crate::decode::DecodedImage> {
    if key.content_revision.is_empty() {
        return None;
    }
    let (width, height) = parse_cover_profile(&key.profile);
    for profile in crate::remote_scan::cover_progress::larger_profiles(&key.profile) {
        let Some((rgba, w, h)) = crate::cache::remote_cover_cache_read(
            &key.source_id,
            &key.asset_id,
            &key.content_revision,
            &key.selection_revision,
            profile,
        ) else {
            continue;
        };
        if (w, h) != parse_cover_profile(profile) {
            continue;
        }
        let source = image::RgbaImage::from_raw(w, h, rgba)?;
        let scaled = image::imageops::resize(
            &source,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        return Some(crate::decode::DecodedImage {
            rgba: scaled.into_raw(),
            width,
            height,
        });
    }
    None
}

fn parse_cover_profile(profile: &str) -> (u32, u32) {
    let mut parts = profile.split('@').next().unwrap_or_default().split('x');
    let width = parts.next().and_then(|value| value.parse().ok());
    let height = parts.next().and_then(|value| value.parse().ok());
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => (width, height),
        _ => (REMOTE_COVER_WIDTH, REMOTE_COVER_HEIGHT),
    }
}

/// Decode the stable selection key used by the Dart cover repository. Older
/// jobs use `default`, and custom callers may provide an opaque revision; in
/// both cases page zero/no crop is the safe fallback rather than silently
/// replacing an explicit user selection with a different page.
fn parse_cover_selection(selection: &str) -> (u32, Option<(f64, f64, f64, f64)>) {
    let mut page = 0;
    let mut crop = None;
    for part in selection.split('|') {
        if let Some(value) = part.strip_prefix("page:") {
            page = value.parse::<u32>().unwrap_or(0);
        } else if let Some(value) = part.strip_prefix("crop:") {
            let values = value
                .split(',')
                .map(str::trim)
                .map(|item| item.parse::<f64>())
                .collect::<std::result::Result<Vec<_>, _>>();
            if let Ok(values) = values {
                if let [x, y, w, h] = values.as_slice() {
                    if [*x, *y, *w, *h].iter().all(|value| value.is_finite())
                        && *w > 0.0
                        && *h > 0.0
                    {
                        crop = Some((*x, *y, *w, *h));
                    }
                }
            }
        }
    }
    (page, crop)
}

fn cover_route_for_job(
    source_id: &str,
    asset_id: &str,
) -> Option<(String, String, Option<String>)> {
    let conn = db::get().lock().ok()?;
    // 优先用 preview 路由（它可能是**最新**的路由：逻辑路径不变而不透明 provider id 已刷新）。
    //
    // **不能要求 `remote_scan_state.status='Running'`**：真实库审查（第 55 轮）实测——
    // 扫描收尾的那一刻（12:56:11 发布索引 vs 12:56:11–12:56:29 的封面失败）两条跳
    // 同时不可用：preview 因"不再 Running"被跳过、而 library_index 尚未落行
    // ⇒ 225 个封面被判 `notFound` 终态、再无重试。这里改为"最新代际 + 身份守卫"，
    // 身份守卫（`session_epoch<>''` + `source_fingerprint=book_sources.fingerprint`）
    // 保证不会读到别的书源/别的会话的残留。
    let preview = conn
        .query_row(
            "SELECT p.logical_path,
                    COALESCE((SELECT type FROM book_sources WHERE id=?1),'unknown'),
                    p.provider_file_id
             FROM remote_scan_preview p
             WHERE p.source_id=?1 AND p.asset_id=?2
               AND p.session_epoch <> ''
               AND p.source_fingerprint=(SELECT fingerprint FROM book_sources WHERE id=?1)
             ORDER BY p.generation DESC LIMIT 1",
            params![source_id, asset_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .ok()?;
    if preview.is_some() {
        return preview;
    }
    let route = conn
        .query_row(
            "SELECT logical_path,provider_id,provider_file_id
             FROM remote_asset_route WHERE source_id=?1 AND asset_id=?2",
            params![source_id, asset_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .ok()?;
    route
}

/// 阅读活跃期：后台封面让路的判定窗口与让路后的重试间隔（第 79 轮，真机驱动）。
const COVER_BACKGROUND_YIELD_IDLE_MS: i64 = 20_000;
const COVER_BACKGROUND_YIELD_SLEEP_MS: u64 = 2_000;

fn wait_for_provider_budget_decision(
    worker_key: &str,
    decision: crate::remote_scan::provider_budget::BudgetDecision,
    now_ms: impl FnOnce() -> i64,
    release_lease: impl FnOnce(),
    sleep: impl FnOnce(Duration),
) -> bool {
    match decision {
        crate::remote_scan::provider_budget::BudgetDecision::Granted => false,
        crate::remote_scan::provider_budget::BudgetDecision::WaitUntil(deadline) => {
            release_lease();
            // The worker has released its durable claim and is throttled, not
            // performing background work. Keep its registry entry so stop
            // confirmation still waits for the sleeping thread to exit.
            set_cover_worker_active(worker_key, false);
            let wait_ms = deadline.saturating_sub(now_ms()).clamp(1, 30_000) as u64;
            sleep(Duration::from_millis(wait_ms));
            true
        }
    }
}

// A newly discovered book can be claimed before its local index is published.
// Bound this retry to the local lookup. Provider NotFound remains terminal.
fn cover_metadata_failure(attempt: i64) -> RemoteScanError {
    if attempt < 3 {
        RemoteScanError::TransientNetwork("cover_metadata_pending".into())
    } else {
        RemoteScanError::NotFound
    }
}

fn run_remote_cover_worker(source_id: &str, session: u64, worker_key: &str) {
    let source_type = db::get().lock().ok().and_then(|conn| {
        conn.query_row(
            "SELECT type FROM book_sources WHERE id=?1",
            [source_id],
            |row| row.get::<_, String>(0),
        )
        .ok()
    });
    let Some(source_type) = source_type else {
        return;
    };
    // 槽位后缀（#2）让并发 worker 各自持有唯一 lease_owner，避免同源两个
    // worker 的租约归属难以区分；token 解析仍取最末段的数字前缀。
    let owner = format!("cover:{worker_key}");
    loop {
        // The setting is checked at every claim boundary.  A toggle cannot
        // interrupt an already-issued HTTP request, but it must prevent the
        // next queued job from starting; pending work remains durable for a
        // later explicit request or scan.
        if !current_cover_fetch_enabled() {
            return;
        }
        let (job, next_retry_at) = {
            let Ok(conn) = db::get().lock() else { return };
            // Independent cover disk budget: before claiming new work, evict
            // oldest unpinned covers if the cover cache exceeds the budget.
            // Pinned (favourite / long-read / user-kept) covers are never
            // evicted automatically.
            let _ = crate::remote_scan::cover_store::reconcile_interrupted_evictions_on(
                &conn,
            );
            let cover_budget =
                crate::remote_scan::persistence::cover_disk_budget_bytes_on(&conn);
            let _ = crate::remote_scan::cover_store::enforce_cover_disk_budget_on(
                &conn,
                cover_budget,
                db::now_ms(),
            );
            let mut worker_state = cover_workers()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if worker_state.exit_barrier {
                drop(conn);
                let state = cover_workers_changed()
                    .wait_while(worker_state, |state| state.exit_barrier)
                    .unwrap_or_else(|error| error.into_inner());
                drop(state);
                continue;
            }
            let _ = crate::remote_scan::cover_store::recover_expired_leases_on(&conn, db::now_ms());
            let active_profile = cover_quality_profile_on(&conn);
            let job = match crate::remote_scan::cover_store::claim_next_job_for_source_session_on(
                &conn,
                source_id,
                &owner,
                db::now_ms(),
                10 * 60 * 1000,
                session,
                &active_profile,
            ) {
                Ok(job) => job,
                Err(_) => return,
            };
            let next_retry_at = if job.is_none() {
                conn.query_row(
                    "SELECT MIN(next_attempt_at) FROM remote_cover_job
                     WHERE source_id=?1 AND state='retry_wait'",
                    [source_id],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .ok()
                .flatten()
            } else {
                None
            };
            if job.is_some() {
                if let Some(active) = worker_state.workers.get_mut(worker_key) {
                    *active = true;
                }
                cover_workers_changed().notify_all();
            }
            drop(worker_state);
            (job, next_retry_at)
        };
        let Some(job) = job else {
            // Keep a retry_wait worker alive until the next durable deadline;
            // no worker slot or SQLite lock is held while waiting.  New
            // pending/visible jobs still wake a fresh worker immediately.
            if let Some(next_retry_at) = next_retry_at {
                let now = db::now_ms();
                if next_retry_at > now {
                    set_cover_worker_active(worker_key, false);
                    std::thread::sleep(std::time::Duration::from_millis(
                        (next_retry_at - now).min(30_000) as u64,
                    ));
                    continue;
                }
            }
            return;
        };
        // 第 79 轮真机结论：手机上门控 4 请求/秒、2 并发，几百个**后台**封面会把带宽与
        // CDN 连接吃满，前台翻页只能夹在中间 ⇒ 用户看到"翻页一直转圈"。
        // 阅读活跃期（最近 COVER_BACKGROUND_YIELD_IDLE_MS 内有过前台网络取页）只让
        // **visible**（用户正看着的封面）继续，background 释放租约稍后重试 ——
        // 任务不丢，只是让路。
        if job.demand_kind == "background"
            && crate::reader::foreground_read_idle_ms()
                .is_some_and(|idle| idle < COVER_BACKGROUND_YIELD_IDLE_MS)
        {
            if let Ok(conn) = db::get().lock() {
                let _ = crate::remote_scan::cover_store::release_job_lease_on(
                    &conn,
                    &job.key,
                    &owner,
                    db::now_ms(),
                );
            }
            set_cover_worker_active(worker_key, false);
            std::thread::sleep(std::time::Duration::from_millis(
                COVER_BACKGROUND_YIELD_SLEEP_MS,
            ));
            continue;
        }
        let route = cover_route_for_job(source_id, &job.key.asset_id);
        let Some((logical_path, provider_id, provider_file_id)) = route else {
            if let Ok(conn) = db::get().lock() {
                let _ = crate::remote_scan::cover_store::mark_job_state_owned_on(
                    &conn,
                    &job.key,
                    &owner,
                    crate::remote_scan::cover_model::CoverJobState::Failed,
                    Some("route_missing"),
                    db::now_ms(),
                );
            }
            continue;
        };
        let local = local_cover_for_job(&job.key);
        if local.is_none() {
            let budget_key = cover_budget_key(source_id, &provider_id);
            let budget_decision =
                crate::remote_scan::provider_budget::global().try_reserve(&budget_key, db::now_ms());
            if wait_for_provider_budget_decision(
                worker_key,
                budget_decision,
                db::now_ms,
                || {
                    if let Ok(conn) = db::get().lock() {
                        let _ = crate::remote_scan::cover_store::release_job_lease_on(
                            &conn,
                            &job.key,
                            &owner,
                            db::now_ms(),
                        );
                    }
                },
                std::thread::sleep,
            ) {
                continue;
            }
        }
        let adapter = crate::api::source::remote_provider_adapter(
            if provider_id == "unknown" {
                &source_type
            } else {
                &provider_id
            },
            session,
            "/",
        );
        let Ok(adapter) = adapter else {
            if let Ok(conn) = db::get().lock() {
                let _ = crate::remote_scan::cover_store::mark_job_state_owned_on(
                    &conn,
                    &job.key,
                    &owner,
                    crate::remote_scan::cover_model::CoverJobState::Blocked,
                    Some("authExpired"),
                    db::now_ms(),
                );
            }
            return;
        };
        if let Some(provider_file_id) = provider_file_id.as_deref() {
            adapter.register_path(&logical_path, provider_file_id);
        }
        let (profile_width, profile_height) = parse_cover_profile(&job.key.profile);
        let (cover_page, cover_crop) = parse_cover_selection(&job.key.selection_revision);
        // 标注 Cover 优先级：底层 CDN Range 门按它决定排队次序，否则封面会被
        // 当作前台请求去抢当前阅读页的许可。
        let fetch = || crate::source::gate::with_priority(RequestPriority::Cover, || {
            cover_source_info(source_id, &logical_path, cover_page)
                .ok_or_else(|| cover_metadata_failure(job.attempt))
                .and_then(|mut info| {
                    // 索引 size 可能因早期"浏览即索引"漏写而为空；这里用远端
                    // stat 补一次，避免封面永久被判 cover_size_missing。
                    if info.size.filter(|value| *value > 0).is_none() {
                        if let Ok(Some(size)) = adapter.file_size(&logical_path) {
                            if size > 0 {
                                info.size = Some(size);
                            }
                        }
                    }
                    fetch_remote_cover_image_with_dimensions(
                        Arc::clone(&adapter),
                        &logical_path,
                        &info.name,
                        info.size,
                        &info.fingerprint,
                        info.asset_kind,
                        info.image_path,
                        profile_width,
                        profile_height,
                        cover_page,
                        cover_crop,
                        CoverFetchTrace {
                            source_id,
                            asset_id: &job.key.asset_id,
                        },
                    )
                })
        });
        let result = local.map_or_else(fetch, Ok);
        match result {
            Ok(image) => {
                // The legacy path-only cache is kept for the default profile
                // only.  Custom profiles are published exclusively through
                // the versioned cache so their pixel dimensions cannot be
                // confused with the historical 340x480 payload.
                let legacy_ok = if (profile_width, profile_height)
                    == (REMOTE_COVER_WIDTH, REMOTE_COVER_HEIGHT)
                    && job.key.selection_revision == "default"
                {
                    write_remote_cover_cache(adapter.as_ref(), &logical_path, &image)
                } else {
                    true
                };
                let cache_ok = legacy_ok
                    && crate::cache::remote_cover_cache_write(
                        source_id,
                        &job.key.asset_id,
                        &job.key.content_revision,
                        &job.key.selection_revision,
                        &job.key.profile,
                        image.width,
                        image.height,
                        &image.rgba,
                    )
                    .is_ok();
                if let Ok(conn) = db::get().lock() {
                    if cache_ok {
                        let checksum = format!("{:x}", sha2::Sha256::digest(&image.rgba));
                        if !crate::remote_scan::cover_store::mark_job_ready_owned_on(
                            &conn,
                            &job.key,
                            &owner,
                            db::now_ms(),
                            image.width,
                            image.height,
                            image.rgba.len() as u64,
                            &checksum,
                        )
                        .unwrap_or(false)
                        {
                            let _ = crate::remote_scan::cover_store::mark_job_state_owned_on(
                                &conn,
                                &job.key,
                                &owner,
                                crate::remote_scan::cover_model::CoverJobState::Failed,
                                Some("coverStorage"),
                                db::now_ms(),
                            );
                        }
                    } else {
                        let _ = crate::remote_scan::cover_store::mark_job_state_owned_on(
                            &conn,
                            &job.key,
                            &owner,
                            crate::remote_scan::cover_model::CoverJobState::Failed,
                            Some("coverStorage"),
                            db::now_ms(),
                        );
                    }
                }
            }
            Err(error) => {
                let (state, code, retry_after) = cover_job_failure_state(&error, job.attempt);
                if let Ok(conn) = db::get().lock() {
                    if state == crate::remote_scan::cover_model::CoverJobState::RetryWait {
                        let _ = crate::remote_scan::cover_store::mark_retry_wait_owned_on(
                            &conn,
                            &job.key,
                            &owner,
                            db::now_ms(),
                            retry_after,
                            code.as_deref(),
                        );
                    } else {
                        // P1-C：终态失败必须记录 failure episode。retryable（沿用既有短退避
                        // 的同一错误集合）在短预算耗尽后获得一次 6h 长期补偿资格；永久失败
                        // 传 None（保持 long_retry_not_before 为 NULL，不参与补偿）。
                        let now = db::now_ms();
                        let episode = if state
                            == crate::remote_scan::cover_model::CoverJobState::Failed
                            && long_retry_is_retryable(&error)
                        {
                            Some(now.saturating_add(
                                crate::remote_scan::cover_store::LONG_RETRY_DELAY_MS,
                            ))
                        } else {
                            None
                        };
                        let _ = crate::remote_scan::cover_store::mark_job_failure_owned_on(
                            &conn,
                            &job.key,
                            &owner,
                            state,
                            code.as_deref(),
                            now,
                            episode,
                        );
                    }
                }
                // 诊断通道（第 55 轮）：封面失败此前**只落库、不进日志**，
                // 导致应用连跑 2.5 小时、225 个失败而 scan_diag.log 一行没有。
                // 只写安全枚举码 + 源/代际/尝试次数 + 资产短标签（脱敏见 `diag`）。
                crate::remote_scan::diag::note(&format!(
                    "cover_fail source={} gen={} attempt={} state={} code={} asset={}",
                    job.key.source_id,
                    job.generation,
                    job.attempt,
                    state.as_str(),
                    code.as_deref().unwrap_or("-"),
                    crate::remote_scan::diag::safe_asset_label(&job.key.asset_id)
                ));
            }
        }
    }
}

/// Resolve a non-secret account identity for the cross-task budget. Newer
/// Android databases use `credential_ref`; desktop/legacy rows may expose an
/// app/client id. If neither exists, source-scoped throttling is the safe
/// fallback and never reads Cookie/password columns.
fn cover_budget_key(source_id: &str, provider_id: &str) -> String {
    let identity = db::get()
        .lock()
        .ok()
        .and_then(|conn| {
            let has_ref: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='credential_ref')",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(false);
            if has_ref {
                conn.query_row(
                    "SELECT COALESCE(NULLIF(credential_ref,''),NULLIF(client_id,''),id)
                     FROM book_sources WHERE id=?1",
                    [source_id],
                    |row| row.get::<_, String>(0),
                )
                .ok()
            } else {
                conn.query_row(
                    "SELECT COALESCE(NULLIF(client_id,''),id)
                     FROM book_sources WHERE id=?1",
                    [source_id],
                    |row| row.get::<_, String>(0),
                )
                .ok()
            }
        })
        .unwrap_or_else(|| source_id.to_string());
    crate::remote_scan::provider_budget::account_key(provider_id, &identity, "")
}

fn start_lock() -> &'static Mutex<()> {
    static START_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    START_LOCK.get_or_init(|| Mutex::new(()))
}

fn next_job_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("remote-scan-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

struct SqliteScanSink {
    /// Runtime session is intentionally kept only in memory. It is used to
    /// wake the shared cover worker as preview pages are discovered; the
    /// durable queue stores only the derived session epoch.
    session: u64,
    /// No complete baseline existed when this full scan started: publish each
    /// completed listing page directly into library_index so the first index
    /// is usable while the full tree is still being scanned.
    progressive_first_publish: bool,
    /// Source this sink commits for (needed by the staged-entries lookup of
    /// the cursor continuation path).
    source_id: String,
    /// Set when the engine drained the in-memory queue for this pass.
    frontier: std::sync::Mutex<FrontierOutcome>,
}

#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone, Copy, Default)]
struct FrontierOutcome {
    retry_in_ms: Option<u64>,
    /// Set when the engine hit the per-pass page budget before the directory
    /// ended; the next pass continues the same logical scan (same generation,
    /// fresh epoch) without treating it as a completed/finished enumeration.
    hit_page_budget: bool,
}

impl SqliteScanSink {
    fn new(session: u64, progressive_first_publish: bool) -> Self {
        Self {
            session,
            progressive_first_publish,
            source_id: String::new(),
            frontier: std::sync::Mutex::new(FrontierOutcome::default()),
        }
    }

    fn with_source(mut self, source_id: &str) -> Self {
        self.source_id = source_id.to_string();
        self
    }

    fn take_retry_hint(&self) -> Option<u64> {
        self.frontier.lock().unwrap().retry_in_ms.take()
    }

    fn take_page_budget(&self) -> bool {
        let mut frontier = self.frontier.lock().unwrap();
        let hit = frontier.hit_page_budget;
        frontier.hit_page_budget = false;
        hit
    }
}

impl ScanCommitSink for SqliteScanSink {
    #[flutter_rust_bridge::frb(ignore)]
    fn previous_fingerprint(
        &self,
        source_id: &str,
        logical_path: &str,
    ) -> Result<Option<String>, RemoteScanError> {
        db::get().lock().unwrap().query_row(
            "SELECT content_fingerprint FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2 AND listing_complete=1",
            params![source_id, normalize_path(logical_path)], |row| row.get(0),
        ).optional().map_err(|_| RemoteScanError::Io("database_read_failed".into()))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn should_recheck_directory(
        &self,
        source_id: &str,
        logical_path: &str,
    ) -> Result<bool, RemoteScanError> {
        let conn = db::get()
            .lock()
            .map_err(|_| RemoteScanError::Io("database_read_failed".into()))?;
        persistence::directory_recheck_due(&conn, source_id, logical_path, db::now_ms())
            .map_err(|_| RemoteScanError::Io("database_read_failed".into()))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn has_unknown_sizes(
        &self,
        source_id: &str,
        logical_path: &str,
    ) -> Result<bool, RemoteScanError> {
        let conn = db::get()
            .lock()
            .map_err(|_| RemoteScanError::Io("database_read_failed".into()))?;
        let path = normalize_path(logical_path);
        // **子树**判定：只要该目录的任意后代还有"大小未知"的文件，就允许继续下钻。
        // 为什么不能用 parent_id 只看直接子项：深层资产（如 /dav/comic/日漫/*.cbz）
        // 的父目录本身不含文件 ⇒ 只看一层就永远走不到它们 ✗，自愈会在第一层停住。
        let matched: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM library_index                  WHERE source_id=?1 AND deleted=0 AND entry_type='file' AND size IS NULL                    AND (path=?2 OR path LIKE ?2 || '/%'))",
                params![source_id, path],
                |row| row.get(0),
            )
            .map_err(|_| RemoteScanError::Io("database_read_failed".into()))?;
        Ok(matched != 0)
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn commits_pages_incrementally(&self) -> bool {
        true
    }

    /// Incremental staging: commit ONE fetched page atomically (progress,
    /// cursor, preview) in a single fenced write.  Returns the accumulated
    /// directory summary only when this was the final page.
    #[flutter_rust_bridge::frb(ignore)]
    fn stage_listing_page(
        &self,
        page: &CommittedDirectory,
        next_cursor: Option<&str>,
        force_recheck: bool,
    ) -> Result<Option<persistence::StagedDirectorySummary>, RemoteScanError> {
        let conn = db::get().lock().unwrap();
        let summary = persistence::commit_listing_page_fenced(
            &conn,
            &page.source_id,
            &page.logical_path,
            &page.entries,
            page.generation,
            &page.session_epoch,
            &page.fingerprint,
            next_cursor,
            &page.asset_kind,
            page.incremental,
            force_recheck,
            page.directory_complete,
            page.completion_verified,
            page.overlap,
            self.progressive_first_publish,
        )
        .map_err(|_| {
            crate::remote_scan::diag::note(&format!(
                "stage_failed step=page_commit source={} gen={} path={}",
                page.source_id, page.generation, page.logical_path
            ));
            RemoteScanError::Io("listing_page_commit_failed".into())
        })?;
        drop(conn);
        crate::remote_scan::cover_revision_stream::notify_cover_revision(&page.source_id, None);
        Ok(summary)
    }

    /// Whole-directory path (browser-provided initial listing / legacy test
    /// seeds).  Even this path is committed in ONE fenced transaction.
    #[flutter_rust_bridge::frb(ignore)]
    fn stage_directory(&self, directory: CommittedDirectory) -> Result<(), RemoteScanError> {
        let conn = db::get().lock().unwrap();
        persistence::commit_listing_page_fenced(
            &conn,
            &directory.source_id,
            &directory.logical_path,
            &directory.entries,
            directory.generation,
            &directory.session_epoch,
            &directory.fingerprint,
            None,
            &directory.asset_kind,
            directory.incremental,
            directory.force_recheck,
            directory.directory_complete,
            directory.completion_verified,
            directory.overlap || !directory.directory_complete,
            self.progressive_first_publish,
        )
        .map_err(|_| {
            crate::remote_scan::diag::note(&format!(
                "stage_failed step=directory_commit source={} gen={} path={}",
                directory.source_id, directory.generation, directory.logical_path
            ));
            RemoteScanError::Io("directory_commit_failed".into())
        })?;
        drop(conn);
        crate::remote_scan::cover_revision_stream::notify_cover_revision(&directory.source_id, None);
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn enqueue_cover(&self, task: CoverTask) -> Result<(), RemoteScanError> {
        let conn = db::get().lock().unwrap();
        let source_type: String = conn
            .query_row(
                "SELECT type FROM book_sources WHERE id=?1",
                [&task.source_id],
                |row| row.get(0),
            )
            .map_err(|_| RemoteScanError::Io("source_lookup_failed".into()))?;
        let book_key = db::book_key_of(&source_type, &task.source_id, &task.logical_path);
        if !persistence::current_generation_is_active_with_epoch(
            &conn,
            &task.source_id,
            task.generation,
            "Running",
            &task.session_epoch,
        )
        .map_err(|_| RemoteScanError::Io("source_proof_lookup_failed".into()))?
        {
            return Err(RemoteScanError::Cancelled);
        }
        // Materialize the same key in the durable queue during discovery.
        // `publish_staged_generation` upserts it again later, so this is
        // idempotent and lets the preview projection show covers early.
        let source_fp: String = conn
            .query_row(
                "SELECT COALESCE(fingerprint,'') FROM book_sources WHERE id=?1",
                [&task.source_id],
                |row| row.get(0),
            )
            .map_err(|_| RemoteScanError::Io("source_identity_lookup_failed".into()))?;
        let key = crate::remote_scan::cover_model::CoverJobKey {
            source_id: task.source_id.clone(),
            asset_id: crate::db::library_index_id(&source_fp, &task.logical_path),
            content_revision: task.fingerprint.clone(),
            selection_revision: "default".into(),
            profile: cover_quality_profile_on(&conn),
        };
        let existing_state: Option<String> = conn
            .query_row(
                "SELECT state FROM remote_cover_job WHERE job_key=?1",
                [key.encode()],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if existing_state.as_deref() == Some("ready") {
            // 已 ready 的封面在重扫中只对齐 generation / session 与兼容依赖行，
            // 不再写入 stage、不逐条唤醒封面 worker、不重置依赖状态。
            let profile = key.profile.clone();
            conn.execute(
                "UPDATE remote_cover_job
                    SET generation=MAX(generation,?2),
                        session_epoch=CASE WHEN ?3<>'' THEN ?3 ELSE session_epoch END
                  WHERE job_key=?1",
                params![key.encode(), task.generation, task.session_epoch],
            )
            .map_err(|_| RemoteScanError::Io("cover_queue_commit_failed".into()))?;
            conn.execute(
                "INSERT INTO remote_cover_dependency(book_key,dependency_path,dependency_fingerprint,profile,status)
                 VALUES(?1,?2,?3,?4,'partial_ready')
                 ON CONFLICT(book_key,dependency_path) DO UPDATE SET
                    dependency_fingerprint=excluded.dependency_fingerprint,
                    profile=excluded.profile,
                    status='partial_ready'",
                params![
                    book_key,
                    crate::remote_scan::model::normalize_path(&task.logical_path),
                    task.fingerprint,
                    profile,
                ],
            )
            .map_err(|_| RemoteScanError::Io("cover_dependency_stage_failed".into()))?;
            return Ok(());
        }
        persistence::stage_cover_task(&conn, task.generation, &book_key, &task)
            .map_err(|_| RemoteScanError::Io("cover_dependency_stage_failed".into()))?;
        crate::remote_scan::cover_store::upsert_job_on(
            &conn,
            &key,
            crate::remote_scan::cover_model::CoverJobState::Pending,
            "background",
            crate::remote_scan::cover_store::background_priority_for_order(task.queue_order),
            task.generation,
            &task.session_epoch,
            crate::db::now_ms(),
            CoverJobUpsertCause::Demand,
        )
        .map_err(|_| RemoteScanError::Io("cover_queue_commit_failed".into()))?;
        self.wake_cover_worker(&task.source_id);
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn spill_directory(&self, task: ScanDirectoryTask) -> Result<(), RemoteScanError> {
        persistence::store_pending_task(&db::get().lock().unwrap(), &task)
            .map_err(|_| RemoteScanError::Io("pending_store_failed".into()))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn take_spilled_directory(
        &self,
        source_id: &str,
        generation: i64,
    ) -> Result<Option<ScanDirectoryTask>, RemoteScanError> {
        persistence::take_pending_task_for_session(&db::get().lock().unwrap(), source_id, generation, self.session)
            .map_err(|_| RemoteScanError::Io("pending_load_failed".into()))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn on_frontier_drained(
        &self,
        retry_in_ms: Option<u64>,
        frontier_empty: bool,
        not_before_ms: i64,
    ) -> Result<(), RemoteScanError> {
        let mut frontier = self.frontier.lock().unwrap();
        if retry_in_ms.is_some() || not_before_ms > 0 {
            let hint =
                retry_in_ms.or(Some((not_before_ms - db::now_ms()).max(1) as u64));
            frontier.retry_in_ms = hint;
        }
        if !frontier_empty {
            frontier.hit_page_budget = true;
        }
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn record_directory_failure(
        &self,
        task: &ScanDirectoryTask,
        error: &RemoteScanError,
    ) -> Result<(), RemoteScanError> {
        let failure_class = crate::remote_scan::engine::classify_directory_failure(error);
        let retryable = failure_class != crate::remote_scan::engine::DirectoryFailureClass::Permanent;
        if !retryable && !crate::remote_scan::engine::is_directory_scoped_failure(error) {
            // Defence in depth: cancellation, storage I/O, unsupported and
            // provider-wide failures must never become a failed directory or
            // erase committed page progress/preview.
            return Ok(());
        }
        let code = error_code(error);
        let mut preview_removed: usize = 0;
        let conn = db::get().lock().unwrap();
        let logical = task.copy_generation.unwrap_or(task.generation);
        let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
        if !persistence::current_generation_is_active_with_epoch(&tx, &task.source_id, logical, "Running", &task.session_epoch)
            .map_err(|_| RemoteScanError::Io("source_proof_lookup_failed".into()))? {
            return Err(RemoteScanError::Cancelled);
        }
        persistence::record_directory_failure_on(
            &tx,
            &task.source_id,
            logical,
            &task.logical_path,
            !retryable,
            code,
        )
        .map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
        if retryable {
            let delay = match error {
                RemoteScanError::RateLimited { retry_after_ms } => retry_after_ms
                    .unwrap_or(crate::remote_scan::engine::DEFAULT_RETRY_HINT_MS)
                    .min(3_600_000),
                RemoteScanError::TransientNetwork(_) => {
                    crate::remote_scan::engine::DEFAULT_RETRY_HINT_MS
                }
                RemoteScanError::Unauthorized => {
                    crate::remote_scan::engine::USER_ACTION_RETRY_HINT_MS
                }
                _ => crate::remote_scan::engine::DEFAULT_RETRY_HINT_MS,
            };
            let not_before = db::now_ms().saturating_add(delay as i64);
            let state = if matches!(error, RemoteScanError::Unauthorized) {
                "BLOCKED"
            } else {
                "WAITING_RETRY"
            };
            persistence::set_scan_run_state_on(
                &tx,
                &task.source_id,
                logical,
                state,
                Some(code),
                not_before,
                true,
            ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
        } else {
            // Permanent failure: the worker will finalize this logical scan
            // as PARTIAL (see the worker error path).  The ledger state is
            // only set there, after the staged pages have been committed.
            // Drop any spilled copy AND any partial page progress of this
            // failed directory in the same transaction; otherwise orphan
            // progress/pages rows keep finalize pending forever instead of
            // allowing the required PARTIAL conclusion.
            let normalized = normalize_path(&task.logical_path);
            tx.execute(
                "DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
                params![&task.source_id, logical, &normalized],
            ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
            tx.execute(
                "DELETE FROM remote_scan_listing_pages WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
                params![&task.source_id, logical, &normalized],
            ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
            tx.execute(
                "DELETE FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
                params![&task.source_id, logical, &normalized],
            ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
            let descendant_prefix = persistence::preview_descendant_prefix(&normalized);
            preview_removed = tx.execute(
                "DELETE FROM remote_scan_preview
                 WHERE source_id=?1 AND generation=?2
                   AND substr(logical_path,1,length(?3))=?3 AND logical_path<>?4",
                params![&task.source_id, logical, descendant_prefix, &normalized],
            ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
            if preview_removed > 0 {
                crate::remote_scan::cover_store::bump_view_revision_on(
                    &tx, &task.source_id, logical, crate::db::now_ms(),
                ).map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
            }
        }
        tx.commit().map_err(|_| RemoteScanError::Io("directory_failure_commit_failed".into()))?;
        if preview_removed > 0 {
            crate::remote_scan::cover_revision_stream::notify_cover_revision(&task.source_id, None);
        }
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn bind_resumed_epoch(&self, session_epoch: &str) -> Result<(), RemoteScanError> {
        // Called before the first task is pulled.  No epoch is persisted here:
        // the ledger row was already written by `advance_logical_scan_on`.
        let _ = session_epoch;
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn staged_entries(&self, path: &str) -> Result<Option<Vec<RemoteEntry>>, RemoteScanError> {
        let conn = db::get().lock().unwrap();
        let rows: Vec<String> = conn
            .prepare(
                "SELECT entries_json FROM remote_scan_listing_stage
                 WHERE source_id=?1 AND (logical_path=?2 OR logical_path=?3)",
            )
            .ok()
            .map(|mut stmt| {
                stmt.query_map(
                    params![&self.source_id, &path, normalize_path(path)],
                    |row| row.get::<_, String>(0),
                )
                .ok()
                .map(|it| it.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
            })
            .unwrap_or_default();
        Ok(rows
            .into_iter()
            .find_map(|j| serde_json::from_str::<Vec<RemoteEntry>>(&j).ok()))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn clear_resumed_directory(
        &self, source_id: &str, generation: i64, logical_path: &str,
    ) -> Result<(), RemoteScanError> {
        let conn = db::get().lock().map_err(|_| RemoteScanError::Io("database_read_failed".into()))?;
        let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| RemoteScanError::Io("pending_store_failed".into()))?;
        let token = i64::try_from(self.session).map_err(|_| RemoteScanError::Cancelled)?;
        let epoch: String = tx.query_row("SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2 AND session_token=?3", params![source_id,generation,token], |r| r.get(0)).map_err(|_| RemoteScanError::Cancelled)?;
        if !persistence::current_generation_is_active_with_epoch(&tx, source_id, generation, "Running", &epoch).map_err(|_| RemoteScanError::Io("source_proof_lookup_failed".into()))? { return Err(RemoteScanError::Cancelled); }
        tx.execute("DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3 AND session_epoch=?4", params![source_id,generation,normalize_path(logical_path),epoch]).map_err(|_| RemoteScanError::Io("pending_store_failed".into()))?;
        tx.commit().map_err(|_| RemoteScanError::Io("pending_store_failed".into()))?;
        Ok(())
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn resolve_task_path(&self, task: &ScanDirectoryTask) -> Result<String, RemoteScanError> {
        // Adapters receive the LOGICAL parent path. SessionRemoteAdapter maps
        // it to the provider id via register_path and uses the same logical
        // parent when mapping child entries; handing it a raw provider id
        // here would make children land under "/fid-xxx/..." instead of
        // "/root/sub/...". Persisted opaque routes are re-registered on every
        // adapter rebuild (register_persisted_adapter_routes).
        Ok(normalize_path(&task.logical_path))
    }
}

impl SqliteScanSink {
    fn wake_cover_worker(&self, source_id: &str) {
        wake_remote_cover_worker(source_id.to_string(), self.session);
    }
}

fn persist_terminal(status: &RemoteScanStatusDto) -> Result<(), String> {
    let state = RemoteScanState {
        source_id: status.source_id.clone(),
        status: match status.status.as_str() {
            "complete" => RemoteScanStatus::Succeeded,
            "running" => RemoteScanStatus::Running,
            _ => RemoteScanStatus::Failed,
        },
        mode: if status.mode == "incremental" {
            RemoteScanMode::Incremental
        } else {
            RemoteScanMode::Snapshot
        },
        generation: status.generation,
        checkpoint: status.checkpoint.clone(),
        last_success_at: status.last_success_at,
        error_code: status.error_code.clone(),
    };
    let conn = db::get().lock().map_err(|_| "scan state unavailable".to_string())?;
    persistence::mark_scan_status(&conn, &state).map_err(|_| "scan state unavailable".to_string())?;
    drop(conn);
    // 扫描**完成**是"资产从此可解析"的时刻，必须在这里补一次封面 reconcile：
    // `notify_source_session_ready` 只接受**已完成**代际，若 session-ready 事件恰好
    // 落在扫描中途（实测：用户点全量扫描的同一秒触发了启动会话预热），那次事件会
    // 静默跳过（拿不到可信绑定）⇒ 遗留失败不会被自愈重挂。
    // 这里直接读该代际的 session_token，不依赖内存里的会话。
    reconcile_completed_scan(status);
    // 诊断通道（第 55 轮）：扫描终态此前不进日志，问题只能靠翻库。
    crate::remote_scan::diag::note(&format!(
        "scan_terminal source={} status={} mode={} gen={} checked={} error={}",
        status.source_id,
        status.status,
        status.mode,
        status.generation,
        status.processed,
        status.error_code.as_deref().unwrap_or("-")
    ));
    Ok(())
}

fn reconcile_completed_scan(status: &RemoteScanStatusDto) {
    if status.status == "complete" {
        if let Ok(conn) = db::get().lock() {
            let token: Option<i64> = conn
                .query_row(
                    "SELECT session_token FROM remote_scan_epoch
                      WHERE source_id=?1 AND generation=?2",
                    rusqlite::params![status.source_id, status.generation],
                    |row| row.get(0),
                )
                .ok();
            if let Some(token) = token.filter(|value| *value > 0) {
                if let Ok(report) =
                    crate::remote_scan::cover_store::reconcile_cover_compensation_for_source_on(
                        &conn,
                        &status.source_id,
                        token as u64,
                        crate::db::now_ms(),
                        crate::remote_scan::cover_store::ReconcileBudget::default(),
                    )
                {
                    if report.compensation_promoted > 0
                        || report.blocker_cleared > 0
                        || report.jobs_created > 0
                    {
                        crate::remote_scan::diag::note(&format!(
                            "cover_reconcile source={} trigger=scan_complete promoted={} cleared={} created={} truncated={}",
                            status.source_id,
                            report.compensation_promoted,
                            report.blocker_cleared,
                            report.jobs_created,
                            report.truncated
                        ));
                    }
                }
            }
        }
    }
}

/// Persist pause/cancel only for the worker's current session, in one write
/// transaction. Failure leaves the existing durable state untouched.
fn persist_stop(job: &ScanJob, label: &str) -> Result<(), String> {
    let generation = job.status.lock().map_err(|_| "scan state unavailable".to_string())?.generation;
    let conn = db::get().lock().map_err(|_| "scan state unavailable".to_string())?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "scan state unavailable".to_string())?;
    let token = i64::try_from(job.config.session).map_err(|_| "scan state unavailable".to_string())?;
    let epoch: String = tx.query_row(
        "SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2 AND session_token=?3",
        params![job.config.source_id, generation, token], |r| r.get(0),
    ).map_err(|_| "scan session no longer current".to_string())?;
    if label == "cancelled" {
        // Cancel may follow a pause/interrupted stop (not only an actively
        // Running worker), but must still be the current epoch for this
        // generation and a non-terminal scan state.
        let scan_status: Option<String> = tx
            .query_row(
                "SELECT lower(status) FROM remote_scan_state WHERE source_id=?1 AND generation=?2",
                params![job.config.source_id, generation],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "scan state unavailable".to_string())?;
        let cancellable = matches!(
            scan_status.as_deref(),
            Some("running") | Some("paused") | Some("interrupted") | Some("waiting_retry") | Some("waitingretry")
        );
        if !cancellable
            || !persistence::active_epoch_matches_on(&tx, &job.config.source_id, generation, &epoch)
                .map_err(|_| "scan state unavailable".to_string())?
        {
            return Err("scan session no longer current".into());
        }
    } else if !persistence::current_generation_is_active_with_epoch(&tx, &job.config.source_id, generation, "Running", &epoch)
        .map_err(|_| "scan state unavailable".to_string())?
    {
        return Err("scan session no longer current".into());
    }
    let state = RemoteScanState {
        source_id: job.config.source_id.clone(), status: RemoteScanStatus::Failed,
        mode: if job.config.mode == "incremental" { RemoteScanMode::Incremental } else { RemoteScanMode::Snapshot },
        generation, checkpoint: persistence::load_checkpoint(&tx, &job.config.source_id).map_err(|_| "scan state unavailable".to_string())?,
        last_success_at: None, error_code: Some(label.into()),
    };
    if label == "cancelled" {
        persistence::mark_scan_status(&tx, &state).map_err(|_| "scan state unavailable".to_string())?;
    } else {
        // Pause is resumable under the SAME logical scan; keep a lowercase
        // 'paused' state row (advance_logical_scan_on recognises it) rather
        // than the absorbing terminal Failed state.
        let updated = tx.execute(
            "UPDATE remote_scan_state SET status='paused',error_code='paused'
             WHERE source_id=?1 AND generation=?2 AND lower(status)='running'",
            params![job.config.source_id, generation],
        ).map_err(|_| "scan state unavailable".to_string())?;
        if updated != 1 { return Err("scan state unavailable".into()); }
    }
    let changed = tx.execute("UPDATE remote_scan_config SET status=?1,updated_at=?2 WHERE source_id=?3 AND generation=?4", params![label, db::now_ms(), job.config.source_id, generation]).map_err(|_| "scan state unavailable".to_string())?;
    if changed != 1 { return Err("scan state unavailable".into()); }
    let run_label = if label == "cancelled" { "CANCELLED" } else { "PAUSED" };
    persistence::set_scan_run_state_on(&tx, &job.config.source_id, generation, run_label, Some(label), 0, false)
        .map_err(|_| "scan state unavailable".to_string())?;
    if label == "cancelled" {
        // ONE shared helper owns rollback of uncommitted staging/preview/
        // cover work of this generation (progressive first-scan directories
        // already published to library_index/listing_state stay committed).
        persistence::discard_staged_generation_on(&tx, &job.config.source_id, generation)
            .map_err(|_| "scan state unavailable".to_string())?;
        tx.execute(
            "DELETE FROM remote_scan_dir_task WHERE source_id=?1 AND logical_scan_id=?2",
            params![job.config.source_id, generation],
        )
        .map_err(|_| "scan state unavailable".to_string())?;
    }
    tx.commit().map_err(|_| "scan state unavailable".to_string())
}

/// Worker terminal disposition for a scan outcome. ONLY a proven
/// directory-scoped provider failure may be finalized as PARTIAL; Io/storage,
/// cancellation, unsupported features, provider-wide and capacity errors keep
/// their non-PARTIAL interrupted/degraded path with all durable progress kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerFailureDecision {
    Complete,
    Partial(&'static str),
    Interrupted(&'static str),
}

/// Terminal commit for a worker outcome. This is the exact function the
/// worker thread calls after draining the frontier; unit tests invoke it
/// directly to prove that non-directory errors never enter finalize and keep
/// all durable progress/preview while exposing degraded/interrupted state.
fn finalize_worker_outcome(
    job: &ScanJob,
    generation: i64,
    session_epoch: &str,
    outcome: Result<(), RemoteScanError>,
) {
    // The control lock serializes terminal commit with pause/cancel. A stop
    // operation holding it already owns the visible terminal state.
    let _control = match job.control.try_lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if job.token.is_cancelled() { return; }
    let source_id = job.config.source_id.clone();
    let forced_partial = match worker_failure_decision(&outcome) {
        WorkerFailureDecision::Complete => None,
        WorkerFailureDecision::Partial(code) => Some(code),
        WorkerFailureDecision::Interrupted(code) => {
            if let Ok(conn) = db::get().lock() {
                let _ = persistence::record_interrupted_fenced(&conn, &source_id, generation, session_epoch, code);
            }
            let mut status = job.status.lock().unwrap();
            status.status = "degraded".into();
            status.error_code = Some(code.into());
            drop(status);
            // Wait-for-retry / re-auth pauses are resumed by
            // remote_scan_recover_due or the next session-ready start;
            // leaving the finished worker in the map would block both.
            if matches!(code, "rateLimited" | "transient" | "authExpired") {
                jobs().lock().unwrap().remove(&source_id);
            }
            return;
        }
    };
    let cover_paused = !current_cover_fetch_enabled();
    let result = match db::get().lock() {
        Ok(conn) => persistence::finalize_scan_fenced(
            &conn, &source_id, generation, session_epoch,
            &job.config.root_path, &job.config.mode, forced_partial,
            if cover_paused { Some("coverFetchPaused") } else { None },
        ),
        Err(_) => Err(rusqlite::Error::InvalidQuery),
    };
    match result {
        Ok(partial) => {
            let mut status = job.status.lock().unwrap();
            refresh_cover_progress(&mut status, generation);
            status.processed = 0;
            if partial {
                status.status = "degraded".into();
                status.error_code = Some(forced_partial.unwrap_or("partialDirectories").into());
            } else {
                status.status = "complete".into();
                status.last_success_at = Some(db::now_ms());
                status.error_code = if cover_paused { Some("coverFetchPaused".into()) } else { None };
                reconcile_completed_scan(&status);
            }
            drop(status);
            wake_remote_cover_worker(source_id, job.config.session);
        }
        Err(_) => {
            // Preserve stage/frontier. If storage is writable, record a
            // fenced interrupted state; a write failure stays observable
            // only in memory and is recovered as interrupted on restart.
            if let Ok(conn) = db::get().lock() {
                let _ = persistence::record_interrupted_fenced(&conn, &source_id, generation, session_epoch, "scanStorage");
            }
            let mut status = job.status.lock().unwrap();
            status.status = "degraded".into();
            status.error_code = Some("scanStorage".into());
        }
    }
}

fn worker_failure_decision(outcome: &Result<(), RemoteScanError>) -> WorkerFailureDecision {
    match outcome {
        Ok(()) => WorkerFailureDecision::Complete,
        Err(error) if crate::remote_scan::engine::is_directory_scoped_failure(error) => {
            WorkerFailureDecision::Partial(error_code(error))
        }
        Err(error) => WorkerFailureDecision::Interrupted(error_code(error)),
    }
}

fn error_code(error: &RemoteScanError) -> &'static str {
    match error {
        RemoteScanError::Unauthorized => "authExpired",
        RemoteScanError::Forbidden => "forbidden",
        RemoteScanError::DirectoryForbidden => "directoryForbidden",
        RemoteScanError::NotFound => "notFound",
        RemoteScanError::RateLimited { .. } => "rateLimited",
        RemoteScanError::TransientNetwork(_) => "transient",
        RemoteScanError::RangeUnavailable => "rangeUnavailable",
        RemoteScanError::MalformedResponse(code) => safe_malformed_code(code.as_str()),
        RemoteScanError::Cancelled => "cancelled",
        RemoteScanError::Unsupported => "unsupported",
        RemoteScanError::Io(_) => "storage",
        RemoteScanError::Provider(message) => provider_failure_code(message),
        RemoteScanError::HttpStatus { .. } => "httpStatus",
    }
}

/// Recover only a proven incremental run. Explicit full requests and
/// interrupted snapshots must still take the snapshot path.
fn recover_incremental(requested: &str, status: Option<&str>, previous: Option<&str>, baseline: bool, resume: bool) -> bool {
    baseline && previous == Some("Incremental")
        && ((requested == "incremental" && status == Some("interrupted"))
            || (resume && matches!(status, Some("interrupted" | "paused" | "WaitingRetry"))))
}

/// Choose the mode for an automatic/manual start using the last durable
/// terminal state and an explicit full-scan proof. A successful terminal row
/// by itself is not enough: legacy builds could persist `Succeeded` for an
/// incremental generation, so the first run after upgrading must establish a
/// full baseline before any incremental scan is allowed.
fn effective_scan_mode(
    requested: &str,
    persisted_status: Option<&str>,
    has_full_baseline: bool,
    resume: bool,
) -> String {
    if resume || !matches!(persisted_status, Some("Succeeded")) || !has_full_baseline {
        "full".to_string()
    } else {
        requested.to_string()
    }
}

const REMOTE_COVER_WIDTH: u32 = 340;
const REMOTE_COVER_HEIGHT: u32 = 480;
/// 封面窗口阶梯的第一档：长图/超大单图只需要最上面的一条带，先按最小窗口取。
/// 旧实现在 32MB 处直接返回"封面不可得"（`cover_size_limit`），该放弃分支已删除：
/// 现在只有"超过硬上限"才拒绝，且必须给出具体原因。
const COVER_HEAD_BYTES: u64 = 24 * 1024 * 1024;
/// 第二档放大：第一档解码不成功（缓冲区被窗口截断）时续读到这么大。
const COVER_HEAD_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 硬上限：超过它就不再尝试读取。128MB 是"覆盖面 × 手机峰值内存"的折中，
/// 也是唯一需要按设备情况调整的旋钮。
const COVER_FETCH_LIMIT_BYTES: u64 = 128 * 1024 * 1024;
/// PDF 封面的文件大小上限。
///
/// **第 79 轮续8（独立评审 I-1）**：这条上限的前提已经失效 —— 它写于"PDF 必须先整包
/// 交给 pdfium"的时代（原注释：不做"下载几百 MB 换一张封面"）。改惰性按需读之后，
/// 一枚 PDF 封面实测只花 **约 292 KB**（`1.pdf` 57.5 MB：打开 8 次读/25 KB + 首页
/// 3 次读/267 KB），真正的成本护栏是 `COVER_READ_BUDGET_*`。留着 128 MB 的硬拒，
/// 代价是用户库里最大的三本（`9.pdf` 204 MB / `10.pdf` 180 MB / `8.pdf` 164 MB）
/// **一枚封面都拿不到**（`cover_pdf_bytes_limit`，终态）—— 恰好是本轮动机点名的文件。
/// 因此放宽到 512 MB：只挡真正的异常巨物，实际取数由读取预算兜底。
const COVER_PDF_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// 快通道允许的单页字节上限（超过就交回常规路径；正常漫画页远小于此）。
const COVER_FAST_PAGE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// 解码像素守卫：窗口放大后仍可能碰到"小体积 → 巨大位图"的解压炸弹。
/// RGBA 峰值 ≈ 像素数 × 4（64MP ≈ 256MB），超过即给具体原因而不是让设备 OOM。
const COVER_MAX_PIXELS: u64 = 64_000_000;
/// 高宽比超过它的源图/页面视为长条：封面只取顶部一条，不再取中间那条。
const COVER_LONG_STRIP_ASPECT: f64 = 3.0;
/// 封面失败的安全子原因（唯一真源）：这些码会进入 `remote_cover_job.error_code`
/// 与本地诊断日志，因此只允许本文件的常量；provider / 解码器原文一律不得出现。
const COVER_REASON_SIZE_MISSING: &str = "cover_size_missing";
const COVER_REASON_BYTES_LIMIT: &str = "cover_bytes_limit";
const COVER_REASON_PDF_BYTES_LIMIT: &str = "cover_pdf_bytes_limit";
const COVER_REASON_PARTIAL_DECODE: &str = "cover_partial_decode_failed";
const COVER_REASON_DECODE: &str = "cover_decode_failed";
const COVER_REASON_PIXELS: &str = "cover_pixels_too_large";
/// ③-1 真实数据复测新增：归档/PDF 的"打不开"必须再分三层，否则部署问题会被
/// 当成"文件坏/封面不可得"而永久结案（实测：开发机 Debug 构建缺 `pdfium.dll` 时，
/// 40/40 个失败样本全部落进同一码，无法自证）。
const COVER_REASON_NATIVE_LIB_MISSING: &str = "cover_native_lib_missing";
const COVER_REASON_DOCUMENT_OPEN: &str = "cover_document_open_failed";
const COVER_REASON_PAGE_RENDER: &str = "cover_page_render_failed";
/// 单封面读取超出预算（归档打开成本过高：`zip` 对每个条目都要读一次 local
/// header 做校验）。**可重试**：第 62 轮的封面快通道把这条路径的请求数降到常数级，
/// 同一个文件再试一次可以成功（实测 2GB CBZ：192 次读被截断 → 8 次读 9 秒成功）。
const COVER_REASON_READ_BUDGET: &str = "cover_read_budget_exceeded";
const COVER_REASONS: [&str; 10] = [
    COVER_REASON_SIZE_MISSING,
    COVER_REASON_BYTES_LIMIT,
    COVER_REASON_PDF_BYTES_LIMIT,
    COVER_REASON_PARTIAL_DECODE,
    COVER_REASON_DECODE,
    COVER_REASON_PIXELS,
    COVER_REASON_NATIVE_LIB_MISSING,
    COVER_REASON_DOCUMENT_OPEN,
    COVER_REASON_PAGE_RENDER,
    COVER_REASON_READ_BUDGET,
];

fn parse_bool_setting(value: Option<String>) -> bool {
    match value
        .as_deref()
        .map(str::trim)
        .map(|value| value.trim_matches('"'))
    {
        Some("false") | Some("0") => false,
        Some("true") | Some("1") => true,
        // Keep the historical default when an older install has no key or a
        // malformed value.  A malformed setting must not silently disable
        // remote cover loading.
        _ => true,
    }
}

fn current_cover_fetch_enabled() -> bool {
    match db::get().lock() {
        Ok(conn) => cover_fetch_enabled_from_conn(&conn),
        Err(_) => true,
    }
}

fn cover_fetch_enabled_from_conn(conn: &rusqlite::Connection) -> bool {
    match db::load_setting_on(conn, "remoteCoverFetchEnabled") {
        Some(value) => parse_bool_setting(Some(value)),
        None => true,
    }
}

/// 单次封面抓取允许从远端读取的**总字节预算**（归档/PDF 路径）。
///
/// 为什么必须有（第 60 轮实测）：115 上一本 2.08GB 的“`.zip`”让归档打开逻辑在
/// **文件尾部顺序扫描了 233MB**（EOCD 定位不到就一直往回找），单枚封面吃掉
/// 233MB 流量 + 数分钟；而后台 worker 是**单线程** ⇒ 一枚封面就把整条队列堵死
/// （`ready` 长时间为 0，用户体感"很慢"）。
/// 预算让这类病态归档**快速失败并给出具体码**（`cover_read_budget_exceeded`），
/// 而不是拖着整条队列。
const COVER_READ_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// **故意整本读**的绝对上限（2026-09-21 用户决策："取消拒绝"）。
///
/// 背景：`COVER_READ_BUDGET_BYTES` 的字节上限会**误伤一次性整本读** ——
/// 真机 82.6 MB 的 MOBI 惰性打开被拒后回退整本读，一次请求 82.6 MB 直接被拒，
/// 封面永远 `cover_read_budget_exceeded`。
/// 现在：`offset == 0 && 一次要完整个文件` 视为**故意整本读**，豁免字节预算；
/// 病态扫描（尾部 EOCD 那类）的特征是**很多次小读**，仍由
/// [`COVER_READ_BUDGET_READS`] 与 [`COVER_READ_BUDGET_MS`] 两条继续兜住。
/// 整本读自身仍受这条 512 MiB 绝对上限约束（与 PDF 的 `COVER_PDF_MAX_BYTES` 同口径）。
const COVER_WHOLE_FILE_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// 这次远端读是否属于"**故意整本读**"（`offset == 0` 且一次要完整个文件、且未超绝对上限）。
///
/// 抽成纯函数是为了可测：超上限的情形需要 512 MiB 的真实缓冲区才能端到端构造，
/// 这里直接用合成数字断言边界。
fn is_deliberate_whole_file(offset: u64, requested: usize, length: u64) -> bool {
    offset == 0 && requested as u64 >= length && length <= COVER_WHOLE_FILE_MAX_BYTES
}
/// 单次封面抓取的**远端读取次数**上限。
///
/// 2026-10-30（S3 大文件实测）：900MB–3GB 的 CBZ 在本地 S3 上 2s 内就
/// 用完 2048 次读，但只读了 4–5MB、字节/时间预算都远未到 —— 失败码却是
/// `cover_read_budget_exceeded`。说明对"条目多/读块小"的大归档，2048 次仍紧。
/// 这里放宽到 8192 次；字节(64MB)与挂钟(30s)两条仍然是硬边界，
/// 病态尾部扫描依旧会被快速挡住，不会回到分钟级转圈。
const COVER_READ_BUDGET_READS: u64 = 8192;
/// 单次封面抓取的**挂钟**上限（兜底：远端变慢时也要让 worker 走下一个 job）。
///
/// 第 79 轮续 3（真机）：原值 45 s 在**手机 + 4 请求/秒门控**下意味着"一张卡片转圈
/// 45 秒以上"（`attempt=2` 再翻倍），用户看到的是"直接一直转圈"。降到 15 s：
/// 不可救的重封面**快速失败**并给出 `cover_read_budget_exceeded`，不再拖住整条队列与
/// 共享门控。字节预算（24MB）保持不变 —— 不牺牲"重但可救"的封面成功率。
const COVER_READ_BUDGET_MS: u128 = 30_000;

/// A bounded random-access source backed by the provider adapter. ZIP/CBZ
/// parsing can therefore read the tail directory and the first page without
/// downloading the whole book or retaining file-sized buffers.
#[flutter_rust_bridge::frb(ignore)]
/// 把 provider 的错误文案归类成**安全的 HTTP 类别**，只用于诊断日志。
///
/// 背景（2026-09-21）：WebDAV 封面出现 226 个 `malformed`，而该码是 `safe_malformed_code`
/// 白名单外**安全折叠**后的结果 ⇒ 数据库与日志里都看不到真因，排查只能靠外部探测。
/// 这里只提取**状态类别**，绝不落盘 provider 原文、URL 或路径细节（脱敏规则见
/// `.trellis/spec/backend/logging-guidelines.md`）。
fn safe_http_class(message: &str) -> &'static str {
    let text = message.to_ascii_lowercase();
    if text.contains("404") || text.contains("not found") || text.contains("不存在") {
        return "404";
    }
    if text.contains("401") || text.contains("unauthor") {
        return "401";
    }
    if text.contains("403") || text.contains("forbidden") || text.contains("denied") {
        return "403";
    }
    if text.contains("429") {
        return "429";
    }
    for code in ["500", "502", "503", "504"] {
        if text.contains(code) {
            return "5xx";
        }
    }
    if text.contains("range") {
        return "range-bad";
    }
    if text.contains("timeout") || text.contains("timed out") || text.contains("超时") {
        return "timeout";
    }
    if text.contains("queue_full") {
        return "queue-full";
    }
    "none"
}

struct AdapterByteSource {
    adapter: Arc<dyn crate::remote_scan::adapter::RemoteProviderAdapter>,
    path: String,
    length: u64,
    /// 本次抓取已从远端读取的字节（预算见 [`COVER_READ_BUDGET_BYTES`]）。
    read_bytes: std::sync::atomic::AtomicU64,
    /// 本次抓取已发生的远端读取次数（预算见 [`COVER_READ_BUDGET_READS`]）。
    read_calls: std::sync::atomic::AtomicU64,
    /// 抓取起点（预算见 [`COVER_READ_BUDGET_MS`]）。
    started_at: std::time::Instant,
    /// 预算上限（常量注入，便于单测用极小预算验证）。
    read_budget: u64,
}

impl AdapterByteSource {
    fn new(
        adapter: Arc<dyn crate::remote_scan::adapter::RemoteProviderAdapter>,
        path: String,
        length: u64,
    ) -> Self {
        Self::with_budget(adapter, path, length, COVER_READ_BUDGET_BYTES)
    }

    fn with_budget(
        adapter: Arc<dyn crate::remote_scan::adapter::RemoteProviderAdapter>,
        path: String,
        length: u64,
        read_budget: u64,
    ) -> Self {
        Self {
            adapter,
            path,
            length,
            read_bytes: std::sync::atomic::AtomicU64::new(0),
            read_calls: std::sync::atomic::AtomicU64::new(0),
            started_at: std::time::Instant::now(),
            read_budget,
        }
    }
}

impl ByteSource for AdapterByteSource {
    // 内部实现细节：**不是**桥接 API。不 ignore 会被 codegen 导出为 wire 函数，
    // 而该类型本身是私有的，导致生成文件引用私有类型、整个 crate 编译失败。
    #[flutter_rust_bridge::frb(ignore)]
    fn len(&self) -> u64 {
        self.length
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || offset >= self.length {
            return Ok(0);
        }
        let requested = (self.length - offset).min(buf.len() as u64) as usize;
        // 预算：病态归档（例如尾部 233MB 的 EOCD 扫描）必须快速失败，
        // 具体失败码由 `cover_open_reason` 从这段稳定文案映射出来。
        let used = self.read_bytes.load(std::sync::atomic::Ordering::Relaxed);
        let calls = self.read_calls.load(std::sync::atomic::Ordering::Relaxed);
        let elapsed_ms = self.started_at.elapsed().as_millis();
        // 2026-09-21（用户决策"取消拒绝"，依赖既有的整本缓存清理机制）：
        // **故意整本读**（offset 0 且一次就要完整个文件）不再受 64 MiB 字节预算约束。
        // 只豁免"字节"这一条：次数(2048)与时间(30s)两条照旧，所以"尾部 EOCD 扫描"
        // 这类**很多次小读**的病态访问仍会被挡住（见 `adapter_byte_source_stops_at_the_read_budget`）。
        let deliberate_whole_file = is_deliberate_whole_file(offset, requested, self.length);
        if deliberate_whole_file {
            crate::remote_scan::diag::note(&format!(
                "cover_whole_file_read bytes={} budget={} calls={calls} asset={}",
                self.length,
                self.read_budget,
                crate::remote_scan::diag::safe_asset_label(&self.path)
            ));
        }
        if (used.saturating_add(requested as u64) > self.read_budget && !deliberate_whole_file)
            || calls >= COVER_READ_BUDGET_READS
            || elapsed_ms > COVER_READ_BUDGET_MS
        {
            let detail = format!(
                "{used}/{} bytes, {calls}/{} reads, {elapsed_ms}ms",
                self.read_budget, COVER_READ_BUDGET_READS
            );
            // 第 81 轮续5：预算失败必须自证"**哪一条**先超"（字节/次数/时间）。
            // 为什么就地记录：上游 `open_document` 的错误路径会把这段文案**映射成具体码**
            // （`cover_open_reason` → `cover_read_budget_exceeded`），到 `cover.fetch`
            // 那个 span 里数字已经丢了 —— 我第一版就是在那里判 `contains` 而永远不成立 ✗。
            // 就地写诊断（scan_diag.log，桌面与手机都能读）+ 一条 perf 事件（无 provider 原文）。
            crate::remote_scan::diag::note(&format!(
                "cover_budget detail={detail} asset={}",
                crate::remote_scan::diag::safe_asset_label(&self.path)
            ));
            if crate::perf::enabled() {
                let mut fields = serde_json::Map::new();
                fields.insert("detail".into(), serde_json::json!(detail.clone()));
                fields.insert(
                    "asset".into(),
                    serde_json::json!(crate::remote_scan::diag::safe_asset_label(&self.path)),
                );
                crate::perf::event("cover.budget", fields);
            }
            return Err(io::Error::other(format!(
                "cover-read-budget exceeded: {detail}"
            )));
        }
        // 网络读**逐次**持 Cover 许可（归档路径此前完全不持许可；
        // 审阅冻结决策 4 要求许可只覆盖网络段、不跨越解码）。
        let governor = blocking_request_governor();
        let _permit = governor
            .acquire(RequestPriority::Cover)
            .map_err(|_| {
                // 队列满也是一类"封面抓不到"的原因，必须留下可判读的痕迹。
                crate::remote_scan::diag::note(&format!(
                    "cover_read_fail step=permit http=queue-full reads={calls} bytes={used} ms={elapsed_ms} asset={}",
                    crate::remote_scan::diag::safe_asset_label(&self.path)
                ));
                io::Error::other("cover_read_queue_full")
            })?;
        let bytes = self
            .adapter
            .read_range(&self.path, offset, requested as u64)
            .map_err(|error| {
                // 2026-09-21：封面抓取失败此前只留一个折叠后的码（`malformed`），
                // 无法区分"路径 404 / 认证 401 / 服务端 5xx / Range 不符合约定 / 超时"。
                // 这里落一条**安全**诊断：状态类别 + 偏移长度 + 读计数与耗时，无 provider 原文。
                let class = safe_http_class(&error.to_string());
                crate::remote_scan::diag::note(&format!(
                    "cover_read_fail step=read http={class} offset={offset} len={requested} reads={calls} bytes={used} ms={elapsed_ms} asset={}",
                    crate::remote_scan::diag::safe_asset_label(&self.path)
                ));
                io::Error::other(error.to_string())
            })?;
        // 读成功但长度异常（服务器无视 Range 返回整包）也要留痕。
        if bytes.len() != requested {
            crate::remote_scan::diag::note(&format!(
                "cover_read_fail step=read-short http=none offset={offset} want={requested} got={} reads={calls} bytes={used} ms={elapsed_ms} asset={}",
                bytes.len(),
                crate::remote_scan::diag::safe_asset_label(&self.path)
            ));
        }
        if bytes.len() > requested {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote range response exceeded requested length",
            ));
        }
        // ⑤：归档/PDF 封面的字节数只能在这里数——这条路径**不经过**
        // `SourceReadAtBytes`（③-1 真实数据复测：PDF 封面抓取 0 个 `source.read_at`
        // 事件），漏掉它等于把"整包下载"的最大一笔藏起来。
        crate::perf::bump(crate::perf::Counter::CoverDocumentReads);
        crate::perf::add(crate::perf::Counter::CoverBytesFetched, bytes.len() as u64);
        self.read_bytes
            .fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        self.read_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

/// 构造一个封面失败原因。参数必须是上面的常量：绝不把 provider / 解码器原文
/// 塞进持久化状态（契约由 `safe_malformed_code` 的白名单与单测共同保证）。
fn cover_reason(code: &'static str) -> RemoteScanError {
    RemoteScanError::MalformedResponse(code.to_string())
}

/// 允许进入持久化状态与诊断日志的 `MalformedResponse` 内部码白名单。
/// 只有封面自己的 9 个原因码会变成具体码；其余内部码（含 range probe 的契约码）
/// 与旧行为一致地折叠成 `malformed`——既保持 UI 既有提示不变，也保证
/// provider / 解码器原文永远不可能出现在数据库或日志里。
fn safe_malformed_code(code: &str) -> &'static str {
    COVER_REASONS
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or("malformed")
}

/// 是否值得"放大窗口再试一次"。只有一种失败值得：缓冲区只是文件的前一段、
/// 像素数据还没读完。头部不是图片、像素超守卫、整页都解不开都不值得再读网络。
fn cover_error_worth_escalating(error: &RemoteScanError) -> bool {
    match error {
        RemoteScanError::MalformedResponse(code) => code.as_str() == COVER_REASON_PARTIAL_DECODE,
        _ => false,
    }
}

/// 封面窗口阶梯：由小到大，最后一跳覆盖整个文件。
/// 返回 `None` 表示超过硬上限——调用方必须给出具体原因，而不是笼统地当"不可得"。
fn cover_read_windows(read_size: u64) -> Option<Vec<u64>> {
    if read_size == 0 || read_size > COVER_FETCH_LIMIT_BYTES {
        return None;
    }
    let mut windows = Vec::new();
    for limit in [
        COVER_HEAD_BYTES,
        COVER_HEAD_MAX_BYTES,
        COVER_FETCH_LIMIT_BYTES,
    ] {
        let window = read_size.min(limit);
        if windows.last() != Some(&window) {
            windows.push(window);
        }
    }
    Some(windows)
}

/// 长条源（高/宽 > [`COVER_LONG_STRIP_ASPECT`]）且调用方没有给显式裁剪时，
/// 封面只取顶部一条：条带高度按目标封面比例（h/w）反推，即"最上面那一格画面"。
/// 普通比例返回 `None`，保持既有中心裁剪行为不变；显式 `crop:` 永不被覆盖。
fn cover_top_band_crop(
    image_width: u32,
    image_height: u32,
    cover_width: u32,
    cover_height: u32,
) -> Option<(f64, f64, f64, f64)> {
    if image_width == 0 || image_height == 0 || cover_width == 0 || cover_height == 0 {
        return None;
    }
    let aspect = f64::from(image_height) / f64::from(image_width);
    if aspect <= COVER_LONG_STRIP_ASPECT {
        return None;
    }
    let band = (f64::from(cover_height) / f64::from(cover_width) / aspect).clamp(0.0, 1.0);
    Some((0.0, 0.0, 1.0, band))
}

/// 只读头部拿像素尺寸，不做整图解码。这四种格式的尺寸信息都在文件最前面
/// （PNG 在首个 IDAT 之前，JPEG 在 SOF，WebP/GIF 在文件头），因此"头部读不出来"
/// 意味着放大窗口也没有意义（不是截断问题）。
fn cover_image_dimensions(bytes: &[u8]) -> Result<(u32, u32), RemoteScanError> {
    let reader = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| cover_reason(COVER_REASON_DECODE))?;
    reader
        .into_dimensions()
        .map_err(|_| cover_reason(COVER_REASON_DECODE))
}

/// 解码一个有界缓冲区，复用既有 `decode_cover` 的裁剪管线（不新造管线）。
/// `truncated` 表示"这个缓冲区可能只是文件的前一段"，失败码据此区分：
/// 截断 → `cover_partial_decode_failed`（值得放大窗口），否则 → `cover_decode_failed`。
fn decode_cover_bounded(
    bytes: &[u8],
    cover_width: u32,
    cover_height: u32,
    crop: Option<(f64, f64, f64, f64)>,
    truncated: bool,
) -> Result<crate::decode::DecodedImage, RemoteScanError> {
    let magic = crate::decode::sniff_image_magic(bytes);
    let (image_width, image_height) = match cover_image_dimensions(bytes) {
        Ok(dimensions) => dimensions,
        Err(error) => {
            // 诊断（安全）：只记**格式标签**与长度，绝不记内容或原文。
            // 这是"为什么解不开"的答案来源（bmp/tiff/heif/zip/text-like…）。
            if crate::perf::enabled() {
                let mut fields = serde_json::Map::new();
                fields.insert(
                    "magic".into(),
                    serde_json::json!(crate::decode::image_magic_label(magic)),
                );
                fields.insert("len".into(), serde_json::json!(bytes.len()));
                crate::perf::event("cover.probe", fields);
            }
            return Err(error);
        }
    };
    if u64::from(image_width) * u64::from(image_height) > COVER_MAX_PIXELS {
        // 解压炸弹：在分配整图之前挡住，而不是让设备 OOM。
        return Err(cover_reason(COVER_REASON_PIXELS));
    }
    let crop =
        crop.or_else(|| cover_top_band_crop(image_width, image_height, cover_width, cover_height));
    crate::decode::decode_cover(bytes, cover_width, cover_height, crop).map_err(|_| {
        cover_reason(if truncated {
            COVER_REASON_PARTIAL_DECODE
        } else {
            COVER_REASON_DECODE
        })
    })
}

/// 归档封面最多向后扫几页（封面页不是图片时，退到下一张真正可解码的图）。
///
/// 动机（③ 实测）：`mobi::image_records()` 只做非图片魔数**黑名单**，KF8/AZW3 的
/// CSS/HTML/资源记录会被当成"页"，`page_bytes(0)` 不是图片 ⇒ 封面永远失败。
/// 有界（3）保证不会为了封面把整本书扫一遍。
const COVER_PAGE_SCAN_LIMIT: u32 = 3;

/// **PDF** 封面最多向后扫几页。
///
/// 第 79 轮续 3（真机）：PDF 页是整张扫描图，一页的取数窗口就是 1–2.5 MB，扫四页加上
/// pdfium 的 xref/对象读取，一本就能吃掉 10–24 MB、几十秒 ⇒ 手机上门控被占满、卡片
/// 长时间转圈。PDF 只试"首页 + 次页"两页；其它格式（记录可能不是图片的 KF8/AZW3）
/// 仍按 [`COVER_PAGE_SCAN_LIMIT`]。
const COVER_PDF_PAGE_SCAN_LIMIT: u32 = 1;

/// 按归档类型取封面扫页上限（PDF 收紧，其它格式保持既有契约）。
fn cover_page_scan_limit(asset_kind: &str) -> u32 {
    if asset_kind == "pdf" {
        COVER_PDF_PAGE_SCAN_LIMIT
    } else {
        COVER_PAGE_SCAN_LIMIT
    }
}

/// 取"第一张真正可解码的页"作为封面：先试用户选择/默认页，再**有界**向后扫。
/// 只有"这一页不是可解码图片"才换页；上限/像素类失败换页无意义，直接返回。
fn decode_first_usable_page(
    document: &dyn crate::document::Document,
    first_page: u32,
    cover_width: u32,
    cover_height: u32,
    crop: Option<(f64, f64, f64, f64)>,
    scan_limit: u32,
) -> Result<crate::decode::DecodedImage, RemoteScanError> {
    let mut last = cover_reason(COVER_REASON_PAGE_RENDER);
    for offset in 0..=scan_limit {
        let page = first_page.saturating_add(offset);
        if page >= document.page_count() {
            break; // 没有更多页
        }
        // 第 79 轮：按封面尺寸取页（`page_bytes_for_display`）。对 PDF 而言这是"让 pdfium
        // 直接按 340 宽栅格化"，而不是先渲染 1600px 长条页再缩小 —— 真机实测单页
        // 0.7–6.8 s / 输出最大 7.3 MB，栅格化面积按宽度平方降下来（长条页实测 ≈15×）。
        //
        // 第 79 轮续8（独立评审 C-3）：取页**失败**必须带着自己的码上抛，不能 `break`。
        // PDF 改惰性读之后，读取预算烧穿/网络失败都发生在**取页**阶段，而旧写法把它们
        // 一律吞成 `cover_page_render_failed`（**不在可重试表**⇒永久失败），恰好与
        // "快速失败并给具体码、重但可救的封面能自愈"的意图相反。
        let bytes = match document.page_bytes_for_display(page, cover_width) {
            Ok(bytes) => bytes,
            Err(error) => {
                let text = format!("{error:#}").to_ascii_lowercase();
                return Err(if text.contains("cover-read-budget") {
                    cover_reason(COVER_REASON_READ_BUDGET)
                } else {
                    cover_reason(COVER_REASON_PAGE_RENDER)
                });
            }
        };
        match decode_cover_bounded(&bytes, cover_width, cover_height, crop, false) {
            Ok(image) => return Ok(image),
            Err(error) => {
                if error_code(&error) != COVER_REASON_DECODE {
                    return Err(error);
                }
                last = error;
            }
        }
    }
    Err(last)
}

/// ⑤ 取证上下文：按源/按 job 记录封面抓取字节，用数据证明"封面不再整包下载"。
/// `asset_id` 是书源作用域内的标识（可能含逻辑路径），但不含 provider 直链、
/// Cookie 或响应正文——与 `perf` 模块的脱敏约束一致。
#[derive(Clone, Copy)]
struct CoverFetchTrace<'a> {
    source_id: &'a str,
    asset_id: &'a str,
}

impl<'a> CoverFetchTrace<'a> {
    /// 一次封面抓取事件。事件流关闭时 `perf` 自身会短路，这里只做常量拼接。
    /// 字段名用 `asset_kind` 而**不是** `kind`：`kind` 是事件流的保留键
    /// （曾把事件类型覆盖成 `pdf`，导致按 kind 过滤全部失效）。
    fn span(self, asset_kind: &'static str, size: u64) -> crate::perf::Span {
        crate::perf::Span::new("cover.fetch")
            .field_str("source", self.source_id)
            .field_str("job", self.asset_id)
            .field_str("asset_kind", asset_kind)
            .field_u64("size", size)
    }
}

/// 按窗口阶梯抓取并解码封面：增量续读（不从头重读），只有"缓冲区被截断"这一种
/// 失败会放大窗口重试一次；仍失败才返回具体原因。网络读取逐次持 Cover 许可，
/// 解码始终在许可之外（审阅冻结决策 4：不跨越解码持有网络许可）。
#[allow(clippy::too_many_arguments)]
fn fetch_cover_by_windows(
    adapter: &dyn crate::remote_scan::adapter::RemoteProviderAdapter,
    path: &str,
    read_size: u64,
    windows: &[u64],
    cover_width: u32,
    cover_height: u32,
    crop: Option<(f64, f64, f64, f64)>,
    trace: CoverFetchTrace<'_>,
) -> Result<crate::decode::DecodedImage, RemoteScanError> {
    let governor = blocking_request_governor();
    let mut buffer: Vec<u8> = Vec::new();
    let mut last_error: Option<RemoteScanError> = None;
    for (attempt, window) in windows.iter().enumerate() {
        let missing = window.saturating_sub(buffer.len() as u64);
        let delta = if missing == 0 {
            Vec::new()
        } else {
            let _permit = governor
                .acquire(RequestPriority::Cover)
                .map_err(|_| RemoteScanError::Provider("request_queue_full".into()))?;
            adapter.read_range(path, buffer.len() as u64, missing)?
        };
        if missing > 0 && delta.is_empty() {
            // 有界读取没有任何进展：再放大窗口只会得到同样的空结果。
            break;
        }
        if missing > 0 {
            crate::perf::bump(crate::perf::Counter::CoverRangeReads);
            crate::perf::add(crate::perf::Counter::CoverBytesFetched, delta.len() as u64);
        }
        buffer.extend_from_slice(&delta);
        let truncated = (buffer.len() as u64) < read_size;
        let span = trace
            .span("image", read_size)
            .field_u64("attempt", attempt as u64 + 1)
            .field_u64("window", *window)
            .field_u64("bytes", delta.len() as u64);
        match decode_cover_bounded(&buffer, cover_width, cover_height, crop, truncated) {
            Ok(image) => {
                span.end();
                return Ok(image);
            }
            Err(error) => {
                span.field_str("code", error_code(&error)).end();
                crate::perf::bump(crate::perf::Counter::CoverFailures);
                if !cover_error_worth_escalating(&error) {
                    return Err(error);
                }
                if attempt + 1 < windows.len() {
                    crate::perf::bump(crate::perf::Counter::CoverEscalations);
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| cover_reason(COVER_REASON_PARTIAL_DECODE)))
}

/// 归档/PDF"打不开"的**安全**细分：只按固定枚举落库，绝不放原文。
///
/// 为什么要单列 `cover_native_lib_missing`：③-1 真实数据复测中，40/40 个失败样本
/// 全部落进同一个笼统码，事后才查出运行实例的 `RCH.exe` 同目录缺 `pdfium.dll`
/// ——部署问题被误判成"封面不可得"。原生库缺失必须能自证。
fn cover_open_reason(error: &anyhow::Error) -> RemoteScanError {
    let text = format!("{error:#}").to_ascii_lowercase();
    if text.contains("cover-read-budget") {
        // 预算中止是**我们自己**的决定，不是文件损坏：给独立码（终态）。
        cover_reason(COVER_REASON_READ_BUDGET)
    } else if text.contains(&crate::document::pdf::PDFIUM_LOAD_FAILURE_MARKER.to_ascii_lowercase())
    {
        // 只有**我们自己的加载器**文案才算"部署缺库"。
        cover_reason(COVER_REASON_NATIVE_LIB_MISSING)
    } else {
        // 2026-09-21 修正（真机 `4.pdf`）：旧实现用 `text.contains("pdfium")` 判定缺库，
        // 而 pdfium-render 的**任何库内错误**文案里都含 "pdfium"（例如
        // `PdfiumLibraryInternalError(...)`）⇒ 页渲染/解析错误被误标成"原生库缺失"，
        // 直接把排查引向部署（当时同进程的 `pdf_diag` 显示 PDF 渲染完全正常，落库却是缺库）。
        // 现在：含 pdfium 但**不是**自家加载器文案的，一律归到"文档打不开"。
        // 该码是**终态**（确定性失败，不再自动重试），用户仍可用"刷新"手动重排。
        cover_reason(COVER_REASON_DOCUMENT_OPEN)
    }
}

/// 归档封面：按真实文件名的格式解析，只取所需的那一页（自动路径 = 第 1 页）。
/// 归档仍走 `AdapterByteSource` 的按需 Range 读取（PDF 除外：pdfium 需要整包）；
/// 该路径的字节由 `AdapterByteSource::read_at` 计入 `CoverBytesFetched`
/// （**不**经过 `SourceReadAtBytes`）。
#[allow(clippy::too_many_arguments)]
fn fetch_cover_from_document(
    adapter: &Arc<dyn crate::remote_scan::adapter::RemoteProviderAdapter>,
    read_path: String,
    read_size: u64,
    document_name: &str,
    page: u32,
    cover_width: u32,
    cover_height: u32,
    crop: Option<(f64, f64, f64, f64)>,
    trace: CoverFetchTrace<'_>,
) -> Result<crate::decode::DecodedImage, RemoteScanError> {
    let asset_kind = if document_name.to_lowercase().ends_with(".pdf") {
        "pdf"
    } else {
        "archive"
    };
    let span = trace.span(asset_kind, read_size);
    let source = AdapterByteSource::new(Arc::clone(adapter), read_path, read_size);
    // 第 62 轮：`.zip/.cbz` 的封面先走**最小 ZIP 读取器**（请求数与文件大小/条目数
    // 无关）。常规路径的 `zip::ZipArchive::new` 会对**每个条目**读一次 local header
    // 做校验 ⇒ 一本 2.08GB、~5000 条目的 CBZ 要上万次请求（115 CDN 单次 243ms
    // ⇒ 约 40 分钟/枚），而 worker 是单线程。快通道拿不到（非 ZIP / ZIP64 /
    // 超限 / 解压失败）就照旧回退，行为不变。
    let lower_name = document_name.to_lowercase();
    if lower_name.ends_with(".zip") || lower_name.ends_with(".cbz") {
        if let Ok(Some(page_bytes)) = crate::document::zip::first_image_bytes_via_central_directory(
            &source,
            COVER_FAST_PAGE_MAX_BYTES,
        ) {
            if let Ok(image) =
                decode_cover_bounded(&page_bytes, cover_width, cover_height, crop, false)
            {
                span.end();
                return Ok(image);
            }
        }
    }
    // 115/夸克/百度 use an opaque id as the logical path; dispatch the
    // parser by the real file name stored in library_index.
    // 封面页取"第一张真正可解码的图"（有界向后扫），见 `decode_first_usable_page`。
    // 扫页上限按格式取：PDF 收紧（页是整张扫描图，扫多了会烧穿封面读取预算）。
    let scan_limit = cover_page_scan_limit(asset_kind);
    // 2026-09-21：封面走**专用入口**——MOBI 只探测到第一张图就停，避免
    // "每条候选记录一次远端 Range"把 30 s 封面预算烧穿（真机 281 条超时）。
    // 其它格式行为不变（见 `document::open_cover_document`）。
    let outcome = crate::document::open_cover_document(source, document_name)
        .map_err(|error| cover_open_reason(&error))
        .and_then(|document| {
            decode_first_usable_page(
                document.as_ref(),
                page,
                cover_width,
                cover_height,
                crop,
                scan_limit,
            )
        });
    match &outcome {
        Ok(_) => {
            span.end();
        }
        Err(error) => {
            let mut span = span.field_str("code", error_code(error));
            // 第 81 轮续2（用户要求：先补诊断）：预算类失败必须能自证"是**哪一条**先超" ——
            // 字节(64MB) / 次数(2048) / 时间(30s)。此前只落一个笼统的
            // `cover_read_budget_exceeded`，只能靠猜（真机 `2.mobi` 放宽预算后仍失败，
            // 无法判断是单条记录太大还是次数/时间不够）。
            //
            // 这段文字由**本模块**生成（`AdapterByteSource::read_at`），只含
            // used/budget/reads/elapsed 数字，不含 provider 原文、URL 或 Cookie ——
            // 与 perf / diag 的脱敏约束一致；错误码本身仍留在白名单内（不被污染）。
            let text = format!("{error:#}");
            if text.contains("cover-read-budget") {
                let detail = text.trim().replace(['\n', '\r'], " ");
                span = span.field_str("budget", detail.clone());
                crate::remote_scan::diag::note(&format!(
                    "cover_budget source={} code={} detail={}",
                    trace.source_id,
                    error_code(error),
                    detail
                ));
            }
            span.end();
            crate::perf::bump(crate::perf::Counter::CoverFailures);
        }
    }
    outcome
}

/// Decode an actual first page for an archive or image-folder cover. The
/// previous implementation treated the first 256 KiB of a ZIP as an image;
/// this function keeps the range-only policy while passing bytes through the
/// existing document and image decoders.
///
/// ③-1：超大单图不再在 32MB 处直接放弃（`cover_size_limit` 放弃分支已删除），
/// 改为"按窗口有界读取 → 解码 → 放大窗口再试一次 → 仍失败给具体原因"；
/// 长条源在自动路径上只截顶部一条带（见 `cover_top_band_crop`）。
#[allow(clippy::too_many_arguments)]
fn fetch_remote_cover_image_with_dimensions(
    adapter: Arc<dyn crate::remote_scan::adapter::RemoteProviderAdapter>,
    path: &str,
    document_name: &str,
    size: Option<u64>,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    image_path: Option<(String, Option<u64>, String)>,
    cover_width: u32,
    cover_height: u32,
    page: u32,
    crop: Option<(f64, f64, f64, f64)>,
    trace: CoverFetchTrace<'_>,
) -> Result<crate::decode::DecodedImage, RemoteScanError> {
    let (read_path, read_size, read_fingerprint, is_archive) = match asset_kind {
        RemoteAssetKind::ArchiveFile => (path.to_string(), size, fingerprint.to_string(), true),
        RemoteAssetKind::ImageFolder | RemoteAssetKind::ImageFile => {
            let Some((image_path, image_size, image_fingerprint)) = image_path else {
                return Err(RemoteScanError::Unsupported);
            };
            (image_path, image_size, image_fingerprint, false)
        }
        _ => return Err(RemoteScanError::Unsupported),
    };
    let Some(read_size) = read_size.filter(|value| *value > 0) else {
        return Err(cover_reason(COVER_REASON_SIZE_MISSING));
    };
    // PDF 必须先整包交给 pdfium（`PdfBook::open`）：先按独立上限拒绝，给出
    // 具体原因，不静默跳过，也不做"下载几百 MB 换一张封面"。
    let is_pdf = is_archive && document_name.to_lowercase().ends_with(".pdf");
    if is_pdf && read_size > COVER_PDF_MAX_BYTES {
        return Err(cover_reason(COVER_REASON_PDF_BYTES_LIMIT));
    }
    // 非归档先算窗口阶梯：超过硬上限在这里就变成具体原因，而不是笼统失败。
    let windows = if is_archive {
        Vec::new()
    } else {
        cover_read_windows(read_size).ok_or_else(|| cover_reason(COVER_REASON_BYTES_LIMIT))?
    };
    // Hold the shared Cover permit across capability probing as well as the
    // actual range reads.  For opaque providers (115/Quark/Baidu), probing
    // itself performs a downurl + HTTP Range request; doing it before the
    // permit would let a scan bypass the foreground-reader reservation.
    // The governor permit is the *coarse* cross-provider guard; it is scoped to
    // the network stages only. Decoding is pure local CPU work and must not
    // hold a network permit (审阅冻结决策 4：不再跨越解码持有网络许可).
    //
    // For 115/Quark the fine-grained priority is carried by the CDN Range gate
    // itself (see `source::gate`), which queues every individual request by
    // priority. This permit remains because it is also the only protection for
    // providers without their own gate (WebDAV / SFTP). 窗口阶梯的每次续读各自
    // 持许可（`fetch_cover_by_windows`），解码一律在许可之外。
    let governor = blocking_request_governor();
    {
        let _permit = governor
            .acquire(RequestPriority::Cover)
            .map_err(|_| RemoteScanError::Provider("request_queue_full".into()))?;
        let capabilities = adapter.capabilities(&read_path, &read_fingerprint)?;
        if !capabilities.range_read {
            return Err(RemoteScanError::RangeUnavailable);
        }
    }
    if is_archive {
        return fetch_cover_from_document(
            &adapter,
            read_path,
            read_size,
            document_name,
            page,
            cover_width,
            cover_height,
            crop,
            trace,
        );
    }
    fetch_cover_by_windows(
        adapter.as_ref(),
        &read_path,
        read_size,
        &windows,
        cover_width,
        cover_height,
        crop,
        trace,
    )
}

#[derive(Clone)]
struct CoverSourceInfo {
    name: String,
    asset_kind: RemoteAssetKind,
    size: Option<u64>,
    fingerprint: String,
    image_path: Option<(String, Option<u64>, String)>,
}

fn cover_source_info(source_id: &str, path: &str, page: u32) -> Option<CoverSourceInfo> {
    let conn = db::get().lock().ok()?;
    let normalized_path = normalize_path(path);
    // 索引行按 **`hash(源指纹, 路径)` 语义**查，而不是 `source_id + path`：
    // 先认本源的行；本源没有时，接受**同指纹兄弟源**的行。
    //
    // 为什么：同一个远端库可能被两个书源指向（例如直连的 `115_…` 与同步镜像
    // `sync_…`），它们 `book_sources.fingerprint` **相同** ⇒ `library_index.id`
    // （PK）**也相同** ⇒ 后扫描的一方会覆盖对方的行。此时按 `source_id` 过滤就
    // 永远查不到，封面被判 `notFound` 且不再重试。
    // （第 55 轮真实库审查实测：115 源 225 个 `notFound` **全部**是这种"行被同指纹的
    // 另一源持有"——id 与路径都相同，只是 `source_id` 不同。）
    //
    // 安全性：命中前提是**源指纹相同**（`id = hash(指纹, 路径)`）且路径一致 ⇒
    // 只可能是"同一份远端库的同一条路径"，不会跨库串数据；
    // 指纹缺失/为空的源仍然只认自己的行（与旧行为一致，是严格的超集）。
    let indexed: Option<(String, String, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT li.name,li.asset_kind,li.size,li.content_fingerprint
               FROM library_index li
              WHERE li.path=?2 AND li.deleted=0
                AND (li.source_id=?1
                     OR li.source_id IN (SELECT id FROM book_sources
                                          WHERE fingerprint=
                                                (SELECT fingerprint FROM book_sources WHERE id=?1)
                                            AND COALESCE(fingerprint,'')<>''))
              ORDER BY CASE WHEN li.source_id=?1 THEN 0 ELSE 1 END, li.updated_at DESC
              LIMIT 1",
            params![source_id, normalized_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .ok()?;
    // preview 元数据：**不要求扫描仍在 Running**（同 `cover_route_for_job` 的理由）。
    // staging 行只要身份守卫成立（`session_epoch<>''` + 源指纹一致）就是可信的；
    // 要求 Running 会在"扫描收尾 → 索引尚未落行"的窗口里制造永久 `notFound`
    // （第 55 轮真实库审查：225 行正是这样被记成终态的）。
    let preview: Option<(String, String, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT p.name,p.asset_kind,p.size,p.content_fingerprint
             FROM remote_scan_preview p
             WHERE p.source_id=?1 AND p.logical_path=?2
               AND p.session_epoch <> ''
               AND p.source_fingerprint=(SELECT fingerprint FROM book_sources WHERE id=?1)
             ORDER BY p.generation DESC LIMIT 1",
            params![source_id, normalized_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .ok()?;
    let (name, asset_kind, size, fingerprint) = preview.or(indexed)?;
    let asset_kind = match asset_kind.as_str() {
        "ArchiveFile" => RemoteAssetKind::ArchiveFile,
        "ImageFolder" => RemoteAssetKind::ImageFolder,
        "ImageFile" => RemoteAssetKind::ImageFile,
        _ => return None,
    };
    let fingerprint = fingerprint.filter(|value| !value.is_empty())?;
    let image_path = if asset_kind == RemoteAssetKind::ImageFolder {
        let source_fingerprint: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id=?1",
                [source_id],
                |row| row.get(0),
            )
            .ok()?;
        let parent_id = db::library_index_id(&source_fingerprint, &normalized_path);
        let generation: Option<i64> = conn
            .query_row(
                "SELECT generation FROM remote_scan_state
                 WHERE source_id=?1 AND status='Running'",
                [source_id],
                |row| row.get(0),
            )
            .optional()
            .ok()?;
        let mut images = if let Some(generation) = generation {
            conn.prepare(
                "SELECT logical_path,name,size,content_fingerprint FROM remote_scan_preview
                 WHERE source_id=?1 AND generation=?2 AND parent_asset_id=?3
                   AND session_epoch <> ''
                   AND source_fingerprint=(SELECT fingerprint FROM book_sources WHERE id=?1)",
            )
            .ok()?
            .query_map(params![source_id, generation, parent_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .ok()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .ok()?
        } else {
            Vec::new()
        };
        if images.is_empty() {
            images = conn
                .prepare(
                    "SELECT path,name,size,content_fingerprint FROM library_index
                 WHERE source_id=?1 AND parent_id=?2 AND asset_kind='ImageFile' AND deleted=0",
                )
                .ok()?
                .query_map(params![source_id, parent_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })
                .ok()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .ok()?;
        }
        images.sort_by(|a, b| crate::util::natural_cmp(&a.1, &b.1));
        images
            .into_iter()
            .nth(usize::try_from(page).ok()?)
            .and_then(|(image_path, _image_name, image_size, image_fingerprint)| {
                Some((
                    image_path,
                    image_size.and_then(|value| u64::try_from(value).ok()),
                    image_fingerprint.filter(|value| !value.is_empty())?,
                ))
            })
    } else {
        None
    };
    Some(CoverSourceInfo {
        name,
        asset_kind,
        size: size.and_then(|value| u64::try_from(value).ok()),
        fingerprint,
        image_path,
    })
}

#[flutter_rust_bridge::frb(ignore)]
fn refresh_cover_progress(status: &mut RemoteScanStatusDto, generation: i64) {
    if let Ok(conn) = db::get().lock() {
        if let Ok(total) =
            persistence::count_staged_cover_tasks(&conn, &status.source_id, generation)
        {
            status.total = status.total.max(total);
        }
        refresh_status_counts(status, &conn, generation);
    }
    // P1-F：锁已释放 ⇒ 在此做缓存可用性校验。
    crate::remote_scan::cover_progress::apply_cover_availability(status);
}

/// Populate the comic-level counters from the durable index/job projection.
/// Queries are best-effort for compatibility with pre-migration databases;
/// a missing additive table yields zero rather than blocking a scan status.
fn refresh_status_counts(
    status: &mut RemoteScanStatusDto,
    conn: &rusqlite::Connection,
    generation: i64,
) {
    let source_id = &status.source_id;
    let published_directories = conn
        .query_row(
            "SELECT COUNT(*) FROM remote_listing_state WHERE source_id=?1 AND scan_generation=?2",
            params![source_id, generation],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    let staged_directories = conn
        .query_row(
            "SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    // Staged pages are already discovered and are safe to expose as
    // progress, but only published rows can establish deletion proof.
    status.directories_checked = published_directories.max(staged_directories);
    // 自适应 TTL/增量扫描可能只重查根目录而跳过子目录；终态统计应展示该源
    // 当前可见的全部漫画与封面（全量重扫期间仍按当前 generation 展示进度）。
    let source_wide = !matches!(
        status.status.as_str(),
        "running" | "queued" | "pausing" | "cancelling"
    );
    let count_generation = if source_wide { 0 } else { generation };
    let indexed_books = conn
        .query_row(
            "SELECT COUNT(DISTINCT id) FROM library_index
             WHERE source_id=?1 AND (?2=0 OR scan_generation=?2) AND deleted=0
               AND ((entry_type='file' AND asset_kind='ArchiveFile')
                    OR (entry_type='dir' AND asset_kind='ImageFolder'))",
            params![source_id, count_generation],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    let staged_books =
        persistence::count_staged_cover_tasks(conn, source_id, generation).unwrap_or(0);
    status.discovered_books = indexed_books.max(staged_books);

    let mut counts = [0_u64; 7];
    let current_profile = cover_quality_profile_on(conn);
    if let Ok(mut stmt) = conn.prepare(
        "SELECT asset_id,state,updated_at,content_revision,selection_revision,profile,
                COALESCE(error_code,'')
           FROM remote_cover_job
          WHERE source_id=?1 AND (?2=0 OR generation=?2) AND profile=?3",
    ) {
        if let Ok(rows) = stmt.query_map(
            params![source_id, count_generation, current_profile],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        ) {
            // P1-F：latest-per-asset（与 UI 的"当前 job"语义一致），
            // 并保留 cover 身份供**锁外**做缓存可用性校验。
            let mut latest_by_asset: HashMap<
                String,
                (String, i64, String, String, String, String),
            > = HashMap::new();
            for row in rows.flatten() {
                let replace = latest_by_asset
                    .get(&row.0)
                    .is_none_or(|(_, updated_at, _, _, _, _)| row.2 >= *updated_at);
                if replace {
                    latest_by_asset.insert(row.0, (row.1, row.2, row.3, row.4, row.5, row.6));
                }
            }
            let tracked_distinct = latest_by_asset.len() as u64;
            let mut other_unknown = 0_u64;
            let mut candidates: Vec<_> = Vec::new();
            // A profile switch can leave only the previous profile on disk.
            // Use the published scan identity for books without a current job.
            if source_wide && tracked_distinct < indexed_books {
                if let Ok(mut books) = conn.prepare(
                    "SELECT id,content_fingerprint FROM library_index
                     WHERE source_id=?1 AND deleted=0 AND content_fingerprint<>''
                       AND ((entry_type='file' AND asset_kind='ArchiveFile')
                         OR (entry_type='dir' AND asset_kind='ImageFolder'))",
                ) {
                    if let Ok(rows) = books.query_map([source_id], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    }) {
                        for (asset, content) in rows.flatten() {
                            if !latest_by_asset.contains_key(&asset) {
                                candidates.push((asset, content, "default".into(), current_profile.clone(), 7));
                            }
                        }
                    }
                }
            }
            for (asset_id, (state, _, content_revision, selection_revision, profile, error_code)) in
                latest_by_asset.into_iter()
            {
                // RG-B F1/F2：`route_missing` 表示该 job 的资产在当前列表/路由表里**已无路由**
                // （跨代际残留的孤儿封面任务），它**不是**真实的抓取失败 ⇒ 不计入"失败"桶，
                // 而是计入 other（UI 显示为"暂不可用 / 已失效"），避免失败率被孤儿严重虚高。
                // 与之配套：failed 是终态，worker 不会重试孤儿 job（不再空转）。
                let is_stale_orphan = state == "failed" && error_code == "route_missing";
                let index = match state.as_str() {
                    "ready" => Some(0),
                    "running" => Some(1),
                    "pending" => Some(2),
                    "retry_wait" => Some(3),
                    "blocked" => Some(4),
                    "unsupported" => Some(5),
                    "failed" if is_stale_orphan => None,
                    "failed" => Some(6),
                    // P1-F：真实未知 durable state **不得静默丢弃**；
                    // F1/F2：孤儿（route_missing）同样落到 other，保持"可见但不计入失败"。
                    _ => None,
                };
                match index {
                    Some(index) => counts[index] = counts[index].saturating_add(1),
                    None => other_unknown = other_unknown.saturating_add(1),
                }
                if let Some(index) = index {
                    candidates.push((
                        asset_id,
                        content_revision,
                        selection_revision,
                        profile,
                        index,
                    ));
                }
            }
            crate::remote_scan::cover_progress::publish_cover_availability_inputs(
                tracked_distinct,
                other_unknown,
                candidates,
            );
        }
    }
    status.ready_books = counts[0];
    status.active_books = counts[1];
    status.pending_books = counts[2];
    status.retry_books = counts[3];
    status.blocked_books = counts[4];
    status.unsupported_books = counts[5];
    status.failed_books = counts[6];
    // During discovery the compatibility stage may precede materialization of
    // `remote_cover_job` (the authoritative listing is still being built).
    // Surface those comics as waiting instead of falsely reporting zero
    // pending work.
    let staged_unmaterialized =
        persistence::count_staged_cover_tasks(conn, source_id, generation).unwrap_or(0);
    if staged_unmaterialized > 0
        && status.ready_books == 0
        && status.active_books == 0
        && status.pending_books == 0
        && status.retry_books == 0
        && status.blocked_books == 0
        && status.unsupported_books == 0
        && status.failed_books == 0
    {
        status.pending_books = staged_unmaterialized;
        // P1-F：这批 staged-only 漫画已被 pending 代表 ⇒ 通知语义层从 no_job 扣除。
        crate::remote_scan::cover_progress::publish_staged_pending_represented(
            staged_unmaterialized,
        );
    }
    status.view_revision =
        crate::remote_scan::cover_store::view_revision(conn, source_id).unwrap_or(0);
    let completed_directories = conn
        .query_row(
            "SELECT COUNT(*) FROM remote_listing_state
             WHERE source_id=?1 AND scan_generation=?2 AND listing_complete=1",
            params![source_id, generation],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    // Progressive publication can make every currently counted directory
    // look complete before the terminal transaction commits.  Counts alone
    // therefore never establish success: require both the UI status and the
    // same-generation durable scan/run conclusions, failing closed on DB errors.
    let durable_complete = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM remote_scan_state s JOIN remote_scan_run r ON r.source_id=s.source_id AND r.logical_scan_id=s.generation WHERE s.source_id=?1 AND s.generation=?2 AND s.status='Succeeded' AND r.state IN ('ENUMERATED','VERIFIED'))",
        params![source_id, generation], |row| row.get::<_, bool>(0),
    ).unwrap_or(false);
    let epoch_proof = conn.query_row(
        "SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2",
        params![source_id, generation], |row| row.get::<_, String>(0),
    ).optional().ok().flatten().is_some_and(|epoch|
        persistence::active_epoch_matches_on(conn, source_id, generation, &epoch).unwrap_or(false));
    let claims_complete = matches!(status.status.as_str(), "complete" | "completed" | "succeeded");
    let completion_proven = epoch_proof && durable_complete
        && status.directories_checked > 0
        && completed_directories == status.directories_checked;
    status.discovery_complete = claims_complete && completion_proven;
    if claims_complete && !completion_proven {
        status.status = "degraded".into();
        status.error_code = Some("scanStateUnverified".into());
    }
    status.listing_phase = if status.discovery_complete {
        "complete".into()
    } else if status.directories_checked > 0 {
        "scanning".into()
    } else {
        "pending".into()
    };
    // Preserve old fields for old UI while making their meaning explicit for
    // new clients: total is discovered comics and processed is ready covers.
    if status.discovered_books > 0 || status.directories_checked > 0 {
        status.total = status.discovered_books;
        status.processed = status.ready_books;
    }
    // Source-level state machine: the durable ledger row is authoritative
    // for a logical scan; fall back to the legacy status mapping when the
    // ledger row does not exist (pre-P1 databases).
    let ledger = persistence::scan_run_on(conn, source_id).ok().flatten();
    let (state, not_before) = match ledger {
        Some(run) if run.logical_scan_id == generation => {
            let mut state = run.state.clone();
            // Never show a stale terminal conclusion or a live-scan label
            // for a worker that ended in degraded/failed state.
            if matches!(state.as_str(), "ENUMERATED" | "VERIFIED") && !status.discovery_complete {
                state.clear();
            } else if (matches!(state.as_str(), "SCANNING" | "WAITING_RETRY") && !matches!(status.status.as_str(), "running" | "queued" | "pausing" | "cancelling")) || (state == "PAUSED" && matches!(status.status.as_str(), "degraded" | "failed" | "interrupted")) {
                state.clear();
            } else if state == "WAITING_RETRY" && run.not_before > 0 && run.not_before <= crate::db::now_ms() {
                state = "SCANNING".into();
            }
            (state, if run.not_before > 0 { Some(run.not_before) } else { None })
        }
        Some(_) => (String::new(), None),
        None => (
            match status.status.as_str() {
                "running" | "queued" | "pausing" | "cancelling" => "SCANNING",
                "paused" => "PAUSED",
                _ => "",
            }
            .into(),
            None,
        ),
    };
    status.retry_not_before = not_before;
    status.source_state = state;
    status.failed_directories = persistence::count_permanent_directory_failures_on(
        conn,
        source_id,
        generation,
    )
    .unwrap_or(0);
    status.waiting_directories = persistence::count_directory_state_on(
        conn,
        source_id,
        generation,
        "waiting_retry",
    )
    .unwrap_or(0);
    // Covers are an independent axis: their unfinished state never changes
    // the enumeration conclusion (PARTIAL/ENUMERATED/VERIFIED); cover
    // progress is reported separately through the cover counts above.
}

fn cover_cache_paths(
    adapter: &dyn crate::remote_scan::adapter::RemoteProviderAdapter,
    logical_path: &str,
) -> Vec<String> {
    let mut paths = vec![logical_path.to_string()];
    if let Some(alias) = adapter.cache_path(logical_path) {
        if alias != logical_path {
            paths.push(alias);
        }
    }
    paths
}

fn write_remote_cover_cache(
    adapter: &dyn crate::remote_scan::adapter::RemoteProviderAdapter,
    logical_path: &str,
    image: &crate::decode::DecodedImage,
) -> bool {
    cover_cache_paths(adapter, logical_path)
        .into_iter()
        .all(|path| {
            crate::cache::cover_cache_write(
                &path,
                0,
                REMOTE_COVER_WIDTH,
                REMOTE_COVER_HEIGHT,
                None,
                &image.rgba,
            )
            .is_ok()
        })
}

#[flutter_rust_bridge::frb(ignore)]
fn job_dto(job: &ScanJob) -> RemoteScanJobDto {
    let status = job.status.lock().unwrap_or_else(|error| error.into_inner());
    RemoteScanJobDto {
        job_id: job.job_id.clone(),
        source_id: status.source_id.clone(),
        status: status.status.clone(),
        mode: status.mode.clone(),
        generation: status.generation,
    }
}

/// Re-register persisted logical→provider path mappings on a freshly built
/// adapter (retry pass rebuild / restarted worker).  Without this, opaque-id
/// providers cannot resolve already-discovered nested directories after a
/// worker rebuild even though the durable routes are present.
fn register_persisted_adapter_routes(
    conn: &rusqlite::Connection,
    adapter: &dyn crate::remote_scan::adapter::RemoteProviderAdapter,
    source_id: &str,
) {
    if let Ok(mut routes) = conn.prepare(
        "SELECT logical_path,provider_file_id FROM remote_asset_route
         WHERE source_id=?1 AND provider_file_id IS NOT NULL
         ORDER BY generation DESC,route_revision DESC",
    ) {
        if let Ok(rows) = routes.query_map([source_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            let mut seen = HashSet::new();
            for (logical_path, provider_path) in rows.flatten() {
                if seen.insert(logical_path.clone()) {
                    adapter.register_path(&logical_path, &provider_path);
                }
            }
        }
    }
    if let Ok(mut routes) = conn.prepare(
        "SELECT logical_path,provider_path FROM remote_scan_directory_route WHERE source_id=?1",
    ) {
        if let Ok(rows) = routes.query_map([source_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for (logical_path, provider_path) in rows.flatten() {
                adapter.register_path(&logical_path, &provider_path);
            }
        }
    }
}

#[flutter_rust_bridge::frb(ignore)]
fn start_job(config: StartConfig, resume: bool) -> std::result::Result<RemoteScanJobDto, String> {
    if !matches!(config.mode.as_str(), "full" | "incremental") {
        return Err("invalid scan mode".into());
    }
    if config.source_type == "local" {
        return Err("source is local-only".into());
    }
    let _reservation = start_lock().lock().unwrap();
    {
        let conn = db::get().lock().unwrap();
        if !persistence::requested_root_matches_source(&conn, &config.source_id, &config.root_path)
            .map_err(|_| "source proof unavailable".to_string())?
        {
            return Err("source root changed".into());
        }
    }
    let existing_job = jobs().lock().unwrap().get(&config.source_id).cloned();
    let mut panicked_worker_exited = false;
    if let Some(existing) = existing_job {
        let completion = existing
            .completion
            .state
            .lock()
            .ok()
            .and_then(|state| *state);
        panicked_worker_exited = completion == Some(false);
        // 正常结束的目录扫描允许在新一轮开始时与封面 worker 并存；
        // 只有 worker panic 时才继续等待其封面 worker 退出，避免遗留脏代际。
        let cover_clear = cover_workers()
            .lock()
            .map(|state| !source_has_cover_worker(&state.workers, &config.source_id))
            .unwrap_or(false);
        let confirmed = completion.is_some() && (!panicked_worker_exited || cover_clear);
        let start_blocked = {
            let status = existing
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let effective_status = if panicked_worker_exited {
                "failed"
            } else {
                &status.status
            };
            existing_worker_blocks_start(effective_status, resume, confirmed)
        };
        if start_blocked {
            return Err("previous scan stop is not confirmed".into());
        }
        let active = !panicked_worker_exited
            && matches!(
                existing
                    .status
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .status
                    .as_str(),
                "running" | "paused"
            );
        if active {
            if !resume {
                return Ok(job_dto(&existing));
            }
            existing.token.cancel();
        }
    }
    // RG-B 健壮性修复（A）：若该源**没有存活 job**，则持久化的 `running` 代际必然是
    // 崩溃/强制退出留下的残留 ⇒ 先落为中断终态再继续。否则下面的 epoch/baseline 证明
    // 会永久拒绝本次启动（用户表现为"扫描启动失败"且无法恢复）。
    let recovered = if panicked_worker_exited {
        let conn = db::get().lock().map_err(|_| "scan recovery unavailable")?;
        persistence::recover_interrupted_scan(&conn, &config.source_id)
            .map_err(|_| "scan recovery unavailable".to_string())?
    } else if !jobs().lock().unwrap().contains_key(&config.source_id) {
        db::get()
            .lock()
            .ok()
            .and_then(|conn| persistence::recover_interrupted_scan(&conn, &config.source_id).ok())
            .unwrap_or(false)
    } else {
        false
    };
    if recovered {
        eprintln!(
            "[remote_scan] recovered residual running generation for {}",
            config.source_id
        );
    }
    // Opened root for opaque providers: `root_path` is the logical/canonical
    // root; the provider addresses it by an opaque id (fid / cid) which the
    // durable directory-route table knows after the first listing.  This is
    // seeded before any listing is fetched, so it must not deadlock on the
    // database lock.
    let provider_root_for_scan: String = db::get()
        .lock()
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT provider_path FROM remote_scan_directory_route
                 WHERE source_id=?1 AND logical_path=?2",
                params![&config.source_id, normalize_path(&config.root_path)],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
        })
        .unwrap_or_else(|| {
            // Initial pass on an opaque provider: the configured `root_path`
            // is the *logical* root ("/0" or "/") while the provider addresses
            // the source root by the opaque id in `book_sources.root_id`.
            // Without this a quark scan would request pdir_fid "/0" instead
            // of "0" and see an empty root.
            if !matches!(config.source_type.as_str(), "115" | "quark" | "baidu" | "139") {
                return config.root_path.clone();
            }
            db::get()
                .lock()
                .ok()
                .and_then(|conn| {
                    let root_id: Option<String> = conn
                        .query_row(
                            "SELECT root_id FROM book_sources WHERE id=?1",
                            [&config.source_id],
                            |row| row.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    root_id.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
                })
                .unwrap_or_else(|| config.root_path.clone())
        });
    let adapter = remote_provider_adapter_with_root(
        &config.source_type,
        config.session,
        &config.root_path,
        &provider_root_for_scan,
    )
    .map_err(|_| "remote session unavailable".to_string())?;
    if crate::api::source::remote_session_is_registered(config.session) {
        remember_live_source_session(&config.source_id, config.session);
    }
    let initial_listing = if resume {
        None
    } else {
        parse_initial_listing(config.initial_listing_json.as_deref())?
    };
    // Preserve the provider root alias even when the configured source root
    // is a non-root path. Opaque providers additionally need each seeded
    // child mapping so recursive tasks can resolve ids without relisting the
    // root directory.
    let configured_root = initial_scan_path(&config.root_path);
    adapter.register_path(&configured_root, &provider_root_for_scan);
    if let Some(entries) = &initial_listing {
        for (entry, provider_path) in entries {
            adapter.register_path(&entry.logical_path, provider_path);
        }
    }
    let conn = db::get().lock().unwrap();
    // Rehydrate opaque provider ids from the durable route table before the
    // worker starts.  This makes a restarted scan able to follow nested 115,
    // Baidu and Quark paths without forcing the user to reopen each folder.
    if let Ok(mut routes) = conn.prepare(
        "SELECT logical_path,provider_file_id FROM remote_asset_route
         WHERE source_id=?1 AND provider_file_id IS NOT NULL
         ORDER BY generation DESC,route_revision DESC",
    ) {
        if let Ok(rows) = routes.query_map([&config.source_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            let mut seen = HashSet::new();
            for (logical_path, provider_path) in rows.flatten() {
                if seen.insert(logical_path.clone()) {
                    adapter.register_path(&logical_path, &provider_path);
                }
            }
        }
    }
    register_persisted_adapter_routes(&conn, adapter.as_ref(), &config.source_id);
    let stored: Option<(i64, Option<String>, String, String, Option<String>)> = conn
        .query_row(
            "SELECT generation,checkpoint,status,mode,error_code FROM remote_scan_state WHERE source_id=?1",
            [&config.source_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(|_| "scan state unavailable".to_string())?;
    let old_generation = stored.as_ref().map(|(generation, _, _, _, _)| *generation);
    let persisted_status = stored.as_ref().map(|(_, _, status, _, _)| status.clone());
    let persisted_mode = stored.as_ref().map(|(_, _, _, mode, _)| mode.clone());
    let persisted_error = stored.as_ref().and_then(|(_, _, _, _, error)| error.clone());
    let has_full_baseline = persistence::has_full_scan_baseline(&conn, &config.source_id)
        .map_err(|_| "scan baseline unavailable".to_string())?;
    let previous_run = persistence::scan_run_on(&conn, &config.source_id)
        .map_err(|_| "scan state unavailable".to_string())?
        .filter(|run| Some(run.logical_scan_id) == old_generation);
    let retry_deadline = previous_run.as_ref()
        .filter(|run| run.state == "WAITING_RETRY" && run.not_before > db::now_ms())
        .map_or(0, |run| run.not_before);
    let progressive_first_publish = !has_full_baseline;
    let incremental_recovery = recover_incremental(
        &config.mode, persisted_status.as_deref(), persisted_mode.as_deref(), has_full_baseline, resume,
    );
    let mode = if incremental_recovery {
        "incremental".to_string()
    } else {
        effective_scan_mode(
            &config.mode,
            persisted_status.as_deref(),
            has_full_baseline,
            resume,
        )
    };
    // 自动增量只做浅扫（根目录）；每 12 小时或手动刷新才强制整树深扫。
    let deep_sweep_due = mode == "incremental"
        && !config.force_recheck
        && persistence::deep_sweep_due_on(&conn, &config.source_id, &configured_root, db::now_ms())
            .unwrap_or(true);
    let force_recheck = config.force_recheck || deep_sweep_due;

    // ---- Stable logical scan id -------------------------------------------
    // A resumable scan cut off by process death, pause or retry is
    // continued under the SAME logical scan (generation).  Page data already
    // staged stays in place; only the fencing epoch is rotated to the new
    // runtime session.  A *new* logical scan still copies the finished stage
    // of the previous interrupted/partial scan of the same source so that a
    // deliberate fresh run keeps old progress; this is the legacy path and is
    // bounded to cases where the previous generation was interrupted.
    let continue_previous = incremental_recovery || mode == "full"
        && matches!(
            (persisted_status.as_deref(), persisted_mode.as_deref()),
            (Some("interrupted") | Some("paused") | Some("WaitingRetry"), Some("Snapshot"))
                | (Some("Failed"), Some("Snapshot"))
        );
    let snapshot_continue = continue_previous
        && (persisted_status.as_deref() != Some("Failed")
            || matches!(persisted_error.as_deref(), Some("rateLimited") | Some("transientNetwork") | Some("authExpired")));
    let mut new_logical_scan = continue_previous && !snapshot_continue;
    let mut generation = if snapshot_continue {
        old_generation.unwrap_or(1)
    } else {
        old_generation.map_or(1, |generation| generation.saturating_add(1))
    };
    // Rebinding of the logical scan and the fencing epoch must yield ONE
    // (generation, epoch) pair: when the previous epoch/ledger row is missing
    // the continuation is refused and a fresh generation is bound instead.
    // Binding the fresh generation into a shadowed local would leave identity,
    // run, worker and terminal writes on different generations (review item).
    let mut resumed_existing_generation = snapshot_continue && previous_run.is_some();
    let session_epoch;
    if resumed_existing_generation {
        // Rotate the epoch token to this runtime session (fencing: the old
        // worker's epoch no longer matches the epoch table).  Staged pages,
        // cover stage and the persisted frontier are not touched.
        match persistence::advance_logical_scan_on(
            &conn,
            &config.source_id,
            generation,
            &config.root_path,
            config.session,
        )
        .map_err(|_| "scan session proof unavailable".to_string())?
        {
            Some(epoch) => session_epoch = epoch,
            None => {
                // Rotation refused (missing epoch or ledger row, identity
                // changed): a fresh generation is the only safe scan.
                generation = generation.saturating_add(1);
                new_logical_scan = true;
                resumed_existing_generation = false;
                session_epoch = persistence::bind_scan_epoch(
                    &conn,
                    &config.source_id,
                    generation,
                    &config.root_path,
                    config.session,
                )
                .map_err(|_| "scan session proof unavailable".to_string())?;
            }
        }
    } else {
        if snapshot_continue {
            // No matching ledger: never reuse a possibly stale generation.
            generation = generation.saturating_add(1);
        }
        session_epoch = persistence::bind_scan_epoch(
            &conn,
            &config.source_id,
            generation,
            &config.root_path,
            config.session,
        )
        .map_err(|_| "scan session proof unavailable".to_string())?;
    }
    // Only an accepted rotation continues the same logical scan: the ledger
    // row must point at this generation and no old-epoch staged/pending work
    // may linger (that would block the terminal check forever).
    let snapshot_continue = resumed_existing_generation
        && persistence::scan_run_on(&conn, &config.source_id)
            .ok()
            .flatten()
            .is_some_and(|run| run.logical_scan_id == generation);

    // ---- Frontier rebuild ------------------------------------------------
    // Two cases continue persisted work:
    //   1. same logical scan resumed (snapshot_continue): rotate the epoch
    //      tag on pending/stage/progress/cover rows, then rebuild the whole
    //      frontier from complete staged dirs + in-progress page cursors;
    //   2. a fresh generation created from a non-resumable failed scan
    //      (new_logical_scan): copy only COMPLETE staged rows / previews and
    //      rebuild the frontier; uncommitted page progress is discarded and
    //      re-listed safely.
    let mut resume_tasks: Vec<ScanDirectoryTask> = Vec::new();
    let mut resume_partial = false;
    let snapshot_continue = snapshot_continue
        || resume
            && mode == "full"
            && old_generation == Some(generation)
            && matches!(
                (persisted_status.as_deref(), persisted_mode.as_deref()),
                (Some("paused") | Some("interrupted") | Some("WaitingRetry"), Some("Snapshot"))
            );
    if snapshot_continue {
        persistence::rebind_resumed_epoch_on(
            &conn,
            &config.source_id,
            generation,
            &session_epoch,
        )
        .map_err(|_| "scan resume unavailable".to_string())?;
        resume_tasks = persistence::rebuild_resume_frontier_on(
            &conn,
            &config.source_id,
            generation,
            &session_epoch,
            &configured_root,
            &mode,
            force_recheck,
        )
        .map_err(|_| "scan resume unavailable".to_string())?;
        resume_partial = true;
    } else if new_logical_scan {
        if let Some(old_gen) = old_generation {
            // Copy only COMPLETE staged rows + previews to the new logical
            // scan and always discard old uncommitted progress/pages/pending
            // (also when no complete stage existed).
            let copied = persistence::copy_completed_generation_on(
                &conn,
                &config.source_id,
                old_gen,
                generation,
                &session_epoch,
            )
            .map_err(|_| "scan resume unavailable".to_string())?;
            if copied {
                resume_tasks = persistence::rebuild_resume_frontier_on(
                    &conn,
                    &config.source_id,
                    generation,
                    &session_epoch,
                    &configured_root,
                    &mode,
                    force_recheck,
                )
                .map_err(|_| "scan resume unavailable".to_string())?;
                resume_partial = true;
            }
        }
    }
    // ---- source-level state machine ---------------------------------------
    // A process restart must not shorten the provider retry window.
    persistence::set_scan_run_state_on(
        &conn,
        &config.source_id,
        generation,
        if retry_deadline > 0 { "WAITING_RETRY" } else { "SCANNING" },
        (retry_deadline > 0).then_some("rateLimited"),
        retry_deadline,
        retry_deadline > 0,
    ).map_err(|_| "scan state unavailable".to_string())?;
    // Legacy rows (pre-P1 builds, sync imports) have no natural sort key:
    // fill a bounded batch so the indexed parent read orders them the same
    // way as freshly scanned rows.  Remaining rows keep working via the
    // NULL-tolerant ORDER BY and are healed on later starts.
    let _ = persistence::backfill_library_index_sort_keys_on(&conn, &config.source_id);
    // Count durable jobs, not books. Never include provider paths or credentials.
    let counts = conn.query_row(
        "SELECT COUNT(CASE WHEN state='ready' THEN 1 END), COUNT(CASE WHEN state='pending' THEN 1 END)
         FROM remote_cover_job WHERE source_id=?1",
        [&config.source_id],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    );
    drop(conn);
    if let Ok((ready, pending)) = counts {
        let reason = if !has_full_baseline { "no_baseline" }
            else if incremental_recovery { "interrupted_incremental" }
            else if snapshot_continue { "resume_full" }
            else if config.mode != mode { "previous_not_successful" }
            else if deep_sweep_due { "deep_due" }
            else { "requested" };
        crate::remote_scan::diag::note(&format!(
            "rch_scan_v2 requested={} effective={mode} reason={reason} generation={generation} baseline={} deep={} ready={ready} pending={pending}",
            config.mode, u8::from(has_full_baseline), u8::from(force_recheck),
        ));
    }
    let token = CancellationToken::new();
    let status = RemoteScanStatusDto {
        source_id: config.source_id.clone(),
        status: "running".into(),
        mode: mode.clone(),
        generation,
        // A fresh generation never inherits a previous scan checkpoint.
        checkpoint: stored.as_ref()
            .filter(|(old, ..)| snapshot_continue && *old == generation)
            .and_then(|(_, checkpoint, ..)| checkpoint.clone()),
        last_success_at: None,
        error_code: None,
        processed: 0,
        // `processed`/`total` are comic-cover counts, not directory-task
        // counts. The exact total becomes known as staged listings discover
        // comic files; until then the UI explicitly says it is discovering.
        total: 0,
        listing_phase: "pending".into(),
        directories_checked: 0,
        discovered_books: 0,
        discovery_complete: false,
        ready_books: 0,
        active_books: 0,
        pending_books: 0,
        retry_books: 0,
        blocked_books: 0,
        unsupported_books: 0,
        failed_books: 0,
        available_books: 0,
        waiting_books: 0,
        other_books: 0,
        view_revision: 0,
        source_state: String::new(),
        retry_not_before: None,
        failed_directories: 0,
        waiting_directories: 0,
    };
    persist_terminal(&status)?;
    {
        let conn = db::get().lock().map_err(|_| "scan state unavailable".to_string())?;
        conn.execute(
            "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,?2,?3,?4,?5,'running',?6)
             ON CONFLICT(source_id) DO UPDATE SET source_type=excluded.source_type,root_path=excluded.root_path,mode=excluded.mode,generation=excluded.generation,status='running',updated_at=excluded.updated_at",
            params![config.source_id, config.source_type, normalize_path(&config.root_path), mode, generation, db::now_ms()],
        ).map_err(|_| "scan state unavailable".to_string())?;
    }
    let job = Arc::new(ScanJob {
        job_id: next_job_id(),
        config: StartConfig {
            mode: mode.clone(),
            initial_listing_json: None,
            force_recheck,
            ..config
        },
        status: Mutex::new(status),
        token: token.clone(),
        completion: Arc::new(ScanCompletion::default()),
        control: Mutex::new(()),
    });
    jobs()
        .lock()
        .unwrap()
        .insert(job.config.source_id.clone(), Arc::clone(&job));
    let response = job_dto(&job);
    let root = initial_scan_path(&job.config.root_path);
    std::thread::spawn(move || {
        let _completion = ScanCompletionGuard(Arc::clone(&job.completion));
        if retry_deadline > 0 {
            wait_until_or_nudge(&token, &job.config.source_id, retry_deadline);
            if token.is_cancelled() {
                finalize_worker_outcome(&job, generation, &session_epoch, Err(RemoteScanError::Cancelled));
                return;
            }
            let saved = db::get().lock().ok().and_then(|conn|
                persistence::set_scan_run_state_fenced(&conn, &job.config.source_id, generation, &session_epoch, "SCANNING", None, 0, false).ok());
            if saved.is_none() {
                finalize_worker_outcome(&job, generation, &session_epoch, Err(RemoteScanError::Io("scan_state_failed".into())));
                return;
            }
        }
        let sink_impl = Arc::new(
            SqliteScanSink::new(job.config.session, progressive_first_publish)
                .with_source(&job.config.source_id),
        );
        let sink: Arc<dyn ScanCommitSink> = sink_impl.clone();
        let engine = RemoteScanEngine::from_dyn(
            adapter,
            Arc::clone(&sink),
            1024,
            4096,
            RetryPolicy::default(),
            token.clone(),
        );
        if resume_partial {
            // Same logical scan or copied new generation: bind the epoch and
            // activate the durable frontier even when the rebuilt task list
            // is empty (pending rows are then claimed directly).
            engine.mark_resumed_epoch(&session_epoch);
            engine.activate_frontier(job.config.source_id.clone(), generation);
        }
        let initial = ScanDirectoryTask::new(&job.config.source_id, root, generation)
            .with_session_epoch(session_epoch.clone());
        let initial = if mode == "incremental" {
            let initial = initial.incremental();
            if job.config.force_recheck {
                initial.force_recheck()
            } else {
                initial
            }
        } else {
            initial
        };
        let mut seeded_listing = initial_listing;
        let mut outcome: std::result::Result<(), RemoteScanError> = if resume_partial {
            // Rebuilt/persisted frontier: process spilled pending tasks first
            // (pulled from the durable table), then the tasks rebuilt from
            // staged listings.  The initial root is NOT re-enqueued here: the
            // rebuilt children frontier already represents the work that
            // remains, and re-listing the root would restart page 1 of a
            // directory that was cut at its page budget.
            engine.seed_resume_tasks(resume_tasks);
            // Pull the durable frontier first: pending tasks (with cursors)
            // are claimed by the engine's run_next through take_spilled_directory;
            // rebuilt children come from the seeded resume queue afterwards.
            let mut result = engine.bind_resumed_epoch_if_any().map(|_| ());
            if result.is_ok() {
                result = engine.run_next().map(|_| ());
            }
            result
        } else {
            engine
                .enqueue_directory(initial)
                .and_then(|_| match seeded_listing.take() {
                    Some(entries) => engine
                        .run_next_with_initial_entries(
                            entries.into_iter().map(|(entry, _)| entry).collect(),
                        )
                        .map(|_| ()),
                    None => engine.run_next().map(|_| ()),
                })
        };
        if outcome.is_ok() {
            let mut status = job.status.lock().unwrap();
            refresh_cover_progress(&mut status, generation);
            status.checkpoint =
                persistence::load_checkpoint(&db::get().lock().unwrap(), &status.source_id)
                    .ok()
                    .flatten();
        }
        while outcome.is_ok() {
            let step = engine.run_next();
            if matches!(step, Ok(false)) {
                break;
            }
            outcome = step.map(|worked| {
                if worked {
                    let mut status = job.status.lock().unwrap();
                    refresh_cover_progress(&mut status, generation);
                    status.checkpoint =
                        persistence::load_checkpoint(&db::get().lock().unwrap(), &status.source_id)
                            .ok()
                            .flatten();
                }
            });
        }
        if matches!(job.status.lock().unwrap().status.as_str(), "paused" | "cancelled") {
            return;
        }
        // The engine drained the in-memory queue.  Outcomes:
        //   * retry pause (rate limit / transient network): WAITING_RETRY with
        //     the provider's not_before; the same logical scan continues later.
        //   * per-pass page budget (frontier not empty): keep the logical scan
        //     open and continue right away from the persisted frontier.
        //   * frontier empty with no outcome: enumeration finished.
        // Run the durable frontier in passes: a per-pass page budget cut or
        // a retryable/authentication pause never returns control to the UI
        // as a terminal state.  The same worker keeps the logical scan alive
        // (sleeping without the DB lock until the provider window, or until a
        // focus nudge), so progress does not depend on anyone polling status
        // or on the scan page staying open.
        let mut pass_retry_hint: Option<u64> = None;
        loop {
            if outcome.is_err() || token.is_cancelled() {
                break;
            }
            let drained_retry = sink_impl.take_retry_hint();
            let drained_budget = sink_impl.take_page_budget();
            if let Some(hint) = drained_retry {
                pass_retry_hint = Some(hint);
            }
            // Skip a waiting window already honoured in this iteration.
            if pass_retry_hint.is_none() && !drained_budget {
                if let Ok(conn) = db::get().lock() {
                    if let Ok(Some(run)) = persistence::scan_run_on(&conn, &job.config.source_id) {
                        if (run.state == "WAITING_RETRY" || run.state == "BLOCKED")
                            && run.not_before > db::now_ms()
                        {
                            pass_retry_hint = Some((run.not_before - db::now_ms()) as u64);
                        }
                    }
                }
            }
            let frontier_remaining = match db::get().lock() {
                Ok(conn) => match persistence::pending_task_count(&conn, &job.config.source_id, generation) {
                    Ok(count) => count,
                    Err(_) => { outcome = Err(RemoteScanError::Io("pending_load_failed".into())); break; }
                },
                Err(_) => { outcome = Err(RemoteScanError::Io("pending_load_failed".into())); break; }
            };
            let more_work = frontier_remaining > 0 || drained_budget;
            if !more_work && pass_retry_hint.is_none() {
                break;
            }
            // Wait for the provider window (if any) outside the DB lock,
            // then continue the same logical scan from the durable frontier.
            let deadline = if let Some(hint) = pass_retry_hint {
                // Respect the provider window: the durable ledger keeps
                // WAITING_RETRY with not_before (visible in status) while
                // the same worker sleeps outside the DB lock.
                let n = db::now_ms().saturating_add(hint as i64);
                let saved = db::get().lock().ok().and_then(|conn|
                    persistence::set_scan_run_state_fenced(&conn, &job.config.source_id, generation, &session_epoch, "WAITING_RETRY", Some("rateLimited"), n, true).ok());
                if saved.is_none() { outcome = Err(RemoteScanError::Io("scan_state_failed".into())); break; }
                {
                    let mut status = job.status.lock().unwrap();
                    status.status = "running".into();
                    status.error_code = Some("waitingRetry".into());
                }
                n
            } else {
                // Page-budget continuation: no provider wait.
                0
            };
            if deadline > 0 {
                wait_until_or_nudge(&token, &job.config.source_id, deadline);
            }
            if token.is_cancelled() {
                break;
            }
            // Continue: rebuild the engine for this pass (same sink keeps
            // its counters; the frontier table is the queue).
            {
                let mut status = job.status.lock().unwrap();
                status.status = "running".into();
                status.error_code = None;
            }
            let saved = db::get().lock().ok().and_then(|conn|
                persistence::set_scan_run_state_fenced(&conn, &job.config.source_id, generation, &session_epoch, "SCANNING", None, 0, false).ok());
            if saved.is_none() { outcome = Err(RemoteScanError::Io("scan_state_failed".into())); break; }
            pass_retry_hint = None;
            // The adapter is consumed by the first engine; create a new one
            // per pass from the same runtime session, re-registering durable
            // routes so opaque providers can still resolve nested directories.
            let pass_adapter = match remote_provider_adapter_with_root(
                &job.config.source_type,
                job.config.session,
                &job.config.root_path,
                &provider_root_for_scan,
            ) {
                Ok(adapter) => adapter,
                Err(_) => {
                    outcome = Err(RemoteScanError::Unauthorized);
                    break;
                }
            };
            if let Ok(conn) = db::get().lock() {
                register_persisted_adapter_routes(&conn, pass_adapter.as_ref(), &job.config.source_id);
            }
            let pass_root = initial_scan_path(&job.config.root_path);
            pass_adapter.register_path(&pass_root, &provider_root_for_scan);
            let engine = RemoteScanEngine::from_dyn(
                pass_adapter,
                Arc::clone(&sink),
                1024,
                4096,
                RetryPolicy::default(),
                token.clone(),
            );
            engine.mark_resumed_epoch(&session_epoch);
            engine.activate_frontier(job.config.source_id.clone(), generation);
            let mut pass_ok = true;
            while pass_ok {
                match engine.run_next() {
                    Ok(true) => {
                        let mut status = job.status.lock().unwrap();
                        refresh_cover_progress(&mut status, generation);
                        status.checkpoint =
                            persistence::load_checkpoint(&db::get().lock().unwrap(), &status.source_id)
                                .ok()
                                .flatten();
                    }
                    Ok(false) => break,
                    Err(error) => {
                        pass_ok = false;
                        outcome = Err(error);
                    }
                }
            }
            if !pass_ok {
                break;
            }
            // Any retry/authentication pause recorded by this pass is read
            // at the top of the next loop iteration (the sink keeps it).
        }
        if outcome.is_ok() && token.is_cancelled() {
            outcome = Err(RemoteScanError::Cancelled);
        }
        finalize_worker_outcome(&job, generation, &session_epoch, outcome);

    });
    Ok(response)
}

#[cfg(test)]
fn fetch_safe_cover_partial(
    adapter: &dyn crate::remote_scan::adapter::RemoteProviderAdapter,
    task: &CoverTask,
) -> Result<Vec<u8>, RemoteScanError> {
    let capabilities = adapter.capabilities(&task.logical_path, &task.fingerprint)?;
    if !capabilities.range_read {
        return Err(RemoteScanError::RangeUnavailable);
    }
    let governor = blocking_request_governor();
    let _permit = governor
        .acquire(RequestPriority::Cover)
        .map_err(|_| RemoteScanError::Provider("request_queue_full".into()))?;
    adapter.read_range(&task.logical_path, 0, 256 * 1024)
}

pub async fn remote_scan_start(
    source_type: String,
    source_id: String,
    session: u64,
    root_path: String,
    mode: String,
    initial_listing_json: Option<String>,
) -> std::result::Result<RemoteScanJobDto, String> {
    start_job(
        StartConfig {
            source_type,
            source_id,
            session,
            root_path,
            mode: mode.to_ascii_lowercase(),
            initial_listing_json,
            force_recheck: false,
        },
        false,
    )
}

/// Start a user-requested scan. Manual incremental scans intentionally bypass
/// the automatic 15-minute directory TTL once, while the ordinary start API
/// retains the inexpensive automatic recheck behavior.
pub async fn remote_scan_start_manual(
    source_type: String,
    source_id: String,
    session: u64,
    root_path: String,
    mode: String,
    initial_listing_json: Option<String>,
) -> std::result::Result<RemoteScanJobDto, String> {
    start_job(
        StartConfig {
            source_type,
            source_id,
            session,
            root_path,
            mode: mode.to_ascii_lowercase(),
            initial_listing_json,
            force_recheck: true,
        },
        false,
    )
}

/// RG-B 健壮性修复（A）：应用启动时调用一次 —— 把崩溃/强制退出留下的 `running` 扫描残留
/// 恢复为**中断终态**，使这些源能重新扫描（否则后续 epoch/baseline 证明会永久拒绝启动）。
///
/// 返回被恢复的源数量（0 = 无残留）。启动时内存 job 表为空，因此该操作是安全的；
/// **运行期不要调用**（会把正在进行的扫描误标为中断）。
pub fn remote_scan_recover_interrupted_all() -> std::result::Result<u32, String> {
    let conn = db::get().lock().map_err(|e| e.to_string())?;
    persistence::recover_all_interrupted_scans(&conn).map_err(|e| e.to_string())
}

/// Whether any native remote-cover queue worker is currently executing.
/// Persisted pending/retry rows are deliberately not treated as active work.
pub fn remote_cover_workers_active() -> std::result::Result<bool, String> {
    let workers = cover_workers()
        .lock()
        .map_err(|_| "cover worker state unavailable".to_string())?;
    Ok(cover_worker_set_is_active(&workers.workers))
}

/// Atomically prevent new cover work from being admitted and report whether a
/// worker already owns active work. Wake requests received under the barrier
/// remain deferred until the caller releases it after canceling exit.
pub fn remote_cover_workers_begin_exit_barrier(request_id: u64) -> bool {
    let mut state = cover_workers()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let active = state.begin_exit_barrier(request_id);
    drop(state);
    cover_workers_changed().notify_all();
    active
}

/// Release the exit barrier and replay any durable worker wake requests.
pub fn remote_cover_workers_end_exit_barrier(request_id: u64) {
    let deferred_wakes = {
        let mut state = cover_workers()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.end_exit_barrier(request_id)
    };
    cover_workers_changed().notify_all();
    for (source_id, session) in deferred_wakes {
        wake_remote_cover_worker(source_id, session);
    }
}

pub fn remote_scan_status(source_id: String) -> Option<RemoteScanStatusDto> {
    if let Some(job) = jobs().lock().unwrap().get(&source_id) {
        let mut status = job
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let completion = job.completion.state.lock().ok().and_then(|s| *s);
        if completion == Some(false) {
            status.status = "failed".into();
            status.error_code = Some("workerPanic".into());
        }
        let cover_active = cover_workers()
            .lock()
            .map(|state| source_has_cover_worker(&state.workers, &source_id))
            .unwrap_or(true);
        let scan_confirmed = completion.is_some() && (completion != Some(false) || !cover_active);
        status.status = visible_scan_status(&status.status, scan_confirmed, cover_active).into();
        if matches!(status.status.as_str(), "pausing" | "cancelling") {
            status.error_code = None;
        }
        if let Ok(conn) = db::get().lock() {
            let generation = status.generation;
            refresh_status_counts(&mut status, &conn, generation);
        }
        // P1-F：锁已释放 ⇒ 在此做缓存可用性校验。
        crate::remote_scan::cover_progress::apply_cover_availability(&mut status);
        return Some(status);
    }
    let conn = db::get().lock().ok()?;
    let durable_cover_progress = || {
        let source_type: String = conn
            .query_row(
                "SELECT type FROM book_sources WHERE id=?1",
                [&source_id],
                |row| row.get(0),
            )
            .ok()?;
        let prefix = format!("{source_type}|{source_id}|%");
        durable_cover_progress_on(&conn, &source_id, &prefix)
    };
    let mut status = conn.query_row(
        "SELECT status,mode,generation,checkpoint,last_success_at,error_code FROM remote_scan_state WHERE source_id=?1", [&source_id],
        |row| {
            let persisted_status: String = row.get(0)?;
            let persisted_mode: String = row.get(1)?;
            Ok(RemoteScanStatusDto {
                source_id: source_id.clone(),
                status: match persisted_status.as_str() { "Succeeded" => "complete", "Running" => "running", "interrupted" => "interrupted", _ => "degraded" }.into(),
                mode: if persisted_mode == "Incremental" { "incremental" } else { "full" }.into(),
                generation: row.get(2)?, checkpoint: row.get(3)?, last_success_at: row.get(4)?, error_code: row.get(5)?, processed: 0, total: 0,
                listing_phase: "pending".into(), directories_checked: 0,
                discovered_books: 0, discovery_complete: false,
                ready_books: 0, active_books: 0, pending_books: 0,
                retry_books: 0, blocked_books: 0, unsupported_books: 0,
                failed_books: 0, view_revision: 0,
        source_state: String::new(),
        retry_not_before: None,
        failed_directories: 0,
        waiting_directories: 0,
                available_books: 0, waiting_books: 0, other_books: 0,
            })
        },
    ).optional().ok().flatten()?;
    // The dependency table is the last *successful* cover projection. Never
    // reuse that old count for a failed/interrupted generation, otherwise a
    // Quark full-scan failure can be rendered as a misleading completed
    // `N/N` progress after the app is restarted.
    let durable_status: Option<String> = conn
        .query_row(
            "SELECT status FROM remote_scan_config WHERE source_id=?1 AND generation=?2",
            params![source_id, status.generation],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(durable_status) = durable_status {
        // Startup recovery updates scan_state before the old config is replaced.
        if status.status != "interrupted" {
            status.status = durable_status;
        }
    }
    // Older versions only persisted `Succeeded`/`Incremental` and therefore
    // cannot prove that a complete full-tree baseline ever existed.  Surface
    // that state as a required full scan instead of advertising a misleading
    // incremental completion; the next coordinator trigger will consequently
    // choose `full` and establish the marker above.
    let terminal_success = matches!(
        status.status.trim().to_ascii_lowercase().as_str(),
        "complete" | "completed" | "succeeded"
    );
    if terminal_success && !persistence::has_full_scan_baseline(&conn, &source_id).unwrap_or(false)
    {
        status.status = "degraded".into();
        status.mode = "full".into();
        status.error_code = Some("fullScanRequired".into());
        status.processed = 0;
        status.total = 0;
    }
    let (durable_total, durable_processed) = if status.status == "complete" {
        durable_cover_progress().unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    status.total = durable_total;
    status.processed = durable_processed;
    let generation = status.generation;
    refresh_status_counts(&mut status, &conn, generation);
    // P1-F：先释放 DB 锁，再做缓存/文件系统校验。
    drop(conn);
    crate::remote_scan::cover_progress::apply_cover_availability(&mut status);
    Some(status)
}

/// Count only canonical cover dependencies that still point at a live
/// library-index asset. Alias rows are lookup/cleanup metadata, not extra
/// comics. Joining the current index also prevents an old generation or a
/// verified remote tombstone from inflating post-restart progress.
fn durable_cover_progress_on(
    conn: &rusqlite::Connection,
    source_id: &str,
    book_key_prefix: &str,
) -> Option<(u64, u64)> {
    conn.query_row(
        "SELECT COUNT(DISTINCT dependency.book_key),
                COUNT(DISTINCT CASE WHEN dependency.status IN ('partial_ready','placeholder') THEN dependency.book_key END)
         FROM remote_cover_dependency dependency
         JOIN library_index live_index
           ON live_index.source_id=?2
          AND live_index.path=dependency.dependency_path
          AND live_index.deleted=0
         WHERE dependency.book_key LIKE ?1
           AND dependency.status <> 'cache_alias'",
        params![book_key_prefix, source_id],
        |row| {
            Ok((
                row.get::<_, i64>(0)?.max(0) as u64,
                row.get::<_, i64>(1)?.max(0) as u64,
            ))
        },
    )
    .ok()
}

/// Ask a running scan worker to look at the durable frontier again after its
/// current pass (used when the user opens a directory that was pushed to the
/// front of the queue).  Best-effort; no-op when no scan is running.
pub fn nudge_running_scan(source_id: &str) {
    let map = running_scan_wakes().lock().unwrap();
    if let Some(cond) = map.get(source_id) {
        cond.notify_all();
    }
}

/// Per-source notify handle used by the running scan worker to sleep between
/// directory passes until a retry deadline OR until a focus push wakes it.
/// Sessions are process-local: never resume a scan from a persisted token.
static LIVE_SOURCE_SESSIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn live_source_sessions() -> &'static Mutex<HashMap<String, u64>> {
    LIVE_SOURCE_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_live_source_session(source_id: &str, session: u64) {
    if session != 0 {
        live_source_sessions()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(source_id.to_string(), session);
    }
}

/// Return a currently registered session only when this source owns it.
fn live_source_session(source_id: &str) -> Option<u64> {
    let session = live_source_sessions()
        .lock()
        .ok()?
        .get(source_id)
        .copied()?;
    (session != 0 && crate::api::source::remote_session_is_registered(session))
        .then_some(session)
}

fn running_scan_wakes() -> &'static Mutex<HashMap<String, Arc<Condvar>>> {
    static WAKES: OnceLock<Mutex<HashMap<String, Arc<Condvar>>>> = OnceLock::new();
    WAKES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Restore a waiting worker even before its deadline. The worker waits
/// outside the database lock before issuing directory requests.
pub fn remote_scan_recover_due(source_id: String, session: u64) -> bool {
    let due: Option<(String, i64, String, String)> = db::get()
        .lock()
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT r.state, r.not_before, s.type, COALESCE(s.path,'/') FROM remote_scan_run r
                 JOIN book_sources s ON s.id=r.source_id AND s.deleted=0
                 WHERE r.source_id=?1",
                [&source_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()
        });
    let Some((state, not_before, source_type, root_path)) = due else {
        return false;
    };
    if state != "WAITING_RETRY" || not_before <= 0 {
        return false;
    }
    if session == 0 || !crate::api::source::remote_session_is_registered(session) {
        return false;
    }
    remember_live_source_session(&source_id, session);
    if jobs().lock().unwrap().contains_key(&source_id) {
        return false;
    }
    start_job(
        StartConfig {
            source_type,
            source_id,
            session,
            root_path,
            mode: "full".into(),
            initial_listing_json: None,
            force_recheck: false,
        },
        true,
    )
    .is_ok()
}

/// Wait until `unix_ms` while holding no database lock.
/// Bound cancellation latency below the 10 s stop timeout even without a nudge.
fn wait_until_or_nudge(cancel: &CancellationToken, source_id: &str, unix_ms: i64) {
    let cond = running_scan_wakes()
        .lock()
        .unwrap()
        .entry(source_id.to_string())
        .or_insert_with(|| Arc::new(Condvar::new()))
        .clone();
    let mut guard = running_scan_wakes().lock().unwrap();
    while !cancel.is_cancelled() && db::now_ms() < unix_ms {
        let remaining = (unix_ms - db::now_ms()).max(0) as u64;
        let slice = remaining.min(250);
        if slice == 0 {
            break;
        }
        let (g, _timeout) = cond
            .wait_timeout(guard, Duration::from_millis(slice))
            .unwrap_or_else(|error| error.into_inner());
        guard = g;
        // Nudges (a user opened a directory that was pushed to the front)
        // wake the condvar early.  Keep sleeping until the provider window
        // ends: the next pass reads the frontier anyway.
    }
}

pub fn remote_scan_pause(source_id: String) -> std::result::Result<(), String> {
    let job = jobs()
        .lock()
        .unwrap()
        .get(&source_id)
        .cloned()
        .ok_or_else(|| "scan job not found".to_string())?;
    let _control = job
        .control
        .try_lock()
        .map_err(|_| "scan control unavailable or busy")?;
    if job.completion.state.lock().ok().and_then(|state| *state) == Some(false) {
        return Err("scan worker failed before stop confirmation".into());
    }
    job.token.cancel();
    if let Err(error) = persist_stop(&job, "paused") {
        let mut status = job.status.lock().unwrap_or_else(|e| e.into_inner());
        status.status = "degraded".into();
        status.error_code = Some("scanStorage".into());
        drop(status);
        // Cancellation was already signalled; do not report stop completion
        // until both the scan and its cover workers have actually exited.
        wait_for_source_workers(&job, Duration::from_secs(10))?;
        return Err(error);
    }
    {
        let mut status = job.status.lock().unwrap_or_else(|e| e.into_inner());
        status.status = "paused".into();
        status.error_code = Some("paused".into());
    }
    wait_for_source_workers(&job, Duration::from_secs(10))
}

pub fn remote_scan_resume(source_id: String) -> std::result::Result<(), String> {
    // Clone the job and drop the jobs() map guard BEFORE entering the branch:
    // start_job() locks the same map again.  With `if let Some(job) =
    // jobs().lock().unwrap().get(...).cloned() { ... }` the temporary mutex
    // guard lives until the end of the whole if-let block (Rust 2021), so the
    // nested lock in start_job deadlocks the calling thread (同进程 pause→resume
    // 15 秒超时).  The guard must be confined to this statement.
    let existing_job = {
        let jobs_guard = jobs().lock().unwrap();
        jobs_guard.get(&source_id).cloned()
    };
    if let Some(job) = existing_job {
        let _control = job
            .control
            .try_lock()
            .map_err(|_| "scan control unavailable or busy")?;
        let mut config = job.config.clone();
        drop(_control);
        // Same-process reconnect: prefer the live session currently owned by
        // this source; keep the original only while it is still registered.
        let old_session = config.session;
        config.session = live_source_session(&config.source_id)
            .or_else(|| {
                (old_session != 0
                    && crate::api::source::remote_session_is_registered(old_session))
                    .then_some(old_session)
            })
            .ok_or_else(|| "remote session unavailable".to_string())?;
        return start_job(config, true).map(|_| ());
    }
    // The job table is empty after an app restart. The session token stored
    // in the epoch belongs to the previous process: a new process may have
    // no such id or may have assigned it to a different source. Use only the
    // live session registered for this source in the current process.
    let (source_type, root_path): (String, String) = db::get()
        .lock()
        .map_err(|_| "scan state unavailable".to_string())?
        .query_row(
            "SELECT type, COALESCE(path,'/') FROM book_sources WHERE id=?1 AND deleted=0",
            [&source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|_| "scan state unavailable".to_string())?
        .ok_or_else(|| "scan job not found".to_string())?;
    let session = live_source_session(&source_id)
        .ok_or_else(|| "remote session unavailable".to_string())?;
    start_job(
        StartConfig {
            source_type,
            source_id,
            session,
            root_path,
            mode: "full".into(),
            initial_listing_json: None,
            force_recheck: false,
        },
        true,
    )
    .map(|_| ())
}

pub fn remote_scan_cancel(source_id: String) -> std::result::Result<(), String> {
    let existing_job = {
        let map = jobs().lock().unwrap();
        map.get(&source_id).cloned()
    };
    let Some(job) = existing_job else {
        // After an app restart (or after the worker exited on a recoverable
        // pause) the in-memory job map is empty, but a paused/interrupted
        // logical scan can still be cancelled and cleaned up from durable
        // state. Reconstruct the minimal job snapshot for persist_stop.
        let derived: Option<(String, String, i64, u64)> = {
            let conn = db::get().lock().map_err(|_| "scan state unavailable".to_string())?;
            conn.query_row(
                "SELECT s.type, COALESCE(NULLIF(s.path,''),'/'), st.generation, e.session_token
                   FROM remote_scan_state st
                   JOIN book_sources s ON s.id=st.source_id AND s.deleted=0
                   JOIN remote_scan_epoch e ON e.source_id=st.source_id AND e.generation=st.generation
                  WHERE st.source_id=?1
                    AND lower(st.status) IN ('running','paused','interrupted','waiting_retry','waitingretry')
                  ORDER BY e.session_token DESC LIMIT 1",
                [&source_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, i64>(3)?.max(0) as u64)),
            )
            .optional()
            .map_err(|_| "scan state unavailable".to_string())?
        };
        let Some((source_type, root_path, generation, session)) = derived else {
            return Err("scan job not found".into());
        };
        let status = RemoteScanStatusDto {
            source_id: source_id.clone(), status: "paused".into(), mode: "full".into(), generation,
            checkpoint: None, last_success_at: None, error_code: Some("cancelled".into()),
            processed: 0, total: 0, listing_phase: "pending".into(), directories_checked: 0,
            discovered_books: 0, discovery_complete: false, ready_books: 0, active_books: 0,
            pending_books: 0, retry_books: 0, blocked_books: 0, unsupported_books: 0,
            failed_books: 0, available_books: 0, waiting_books: 0, other_books: 0,
            view_revision: 0, source_state: String::new(), retry_not_before: None,
            failed_directories: 0, waiting_directories: 0,
        };
        let job = Arc::new(ScanJob {
            job_id: format!("persisted-cancel-{source_id}"),
            config: StartConfig {
                source_type, source_id: source_id.clone(), session, root_path,
                mode: "full".into(), initial_listing_json: None, force_recheck: false,
            },
            status: Mutex::new(status),
            token: CancellationToken::new(),
            completion: Arc::new(ScanCompletion::default()),
            control: Mutex::new(()),
        });
        persist_stop(&job, "cancelled")?;
        jobs().lock().unwrap().remove(&source_id);
        return Ok(());
    };
    let _control = job
        .control
        .try_lock()
        .map_err(|_| "scan control unavailable or busy")?;
    if job.completion.state.lock().ok().and_then(|state| *state) == Some(false) {
        return Err("scan worker failed before stop confirmation".into());
    }
    job.token.cancel();
    if let Err(error) = persist_stop(&job, "cancelled") {
        let mut status = job.status.lock().unwrap_or_else(|e| e.into_inner());
        status.status = "degraded".into();
        status.error_code = Some("scanStorage".into());
        drop(status);
        // Cancellation was already signalled; do not report stop completion
        // until both the scan and its cover workers have actually exited.
        wait_for_source_workers(&job, Duration::from_secs(10))?;
        return Err(error);
    }
    {
        let mut status = job.status.lock().unwrap_or_else(|e| e.into_inner());
        status.status = "cancelled".into();
        status.error_code = Some("cancelled".into());
    }
    wait_for_source_workers(&job, Duration::from_secs(10))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_scan::adapter::{RemoteCapabilities, RemoteProviderAdapter};
    use crate::remote_scan::model::{normalize_path, RemoteAssetKind};
    use std::io;
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    #[test]
    fn progressive_publish_failed_terminal_never_advertises_discovery_complete() {
        // The fixture uses the same global DB and real DTO entry point as the
        // application, guarded by the project's isolated test DB facility.
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("discovery-terminal");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        let epoch;
        {
            let conn = db::get().lock().unwrap();
            conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)", params![source, format!("{ns}-fp")]).unwrap();
            epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", 7).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
            persistence::stage_listing_page_verified(&conn, &source, "/", &[], 1, "root", RemoteAssetKind::ContainerDir, false, &epoch, true, false).unwrap();
            persistence::publish_first_scan_listing_fenced(&conn, &source, "/", &[], 1, "root", RemoteAssetKind::ContainerDir, &epoch).unwrap();
            conn.execute_batch("CREATE TEMP TRIGGER fail_discovery_terminal BEFORE UPDATE ON remote_scan_config BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
            let result = persistence::finalize_scan_fenced(&conn, &source, 1, &epoch, "/", "full", None, None);
            conn.execute_batch("DROP TRIGGER fail_discovery_terminal;").unwrap();
            assert!(result.is_err(), "terminal transaction must fail");
            let snapshot: (String, i64, i64, i64) = conn.query_row(
                "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1), (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1), (SELECT COUNT(*) FROM remote_listing_state WHERE source_id=?1 AND listing_complete=1), (SELECT COUNT(*) FROM remote_scan_baseline WHERE source_id=?1)", [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ).unwrap();
            assert_eq!(snapshot, ("Running".into(), 1, 1, 0));
        }
        let completion = Arc::new(ScanCompletion::default());
        *completion.state.lock().unwrap() = Some(true);
        let job = Arc::new(ScanJob {
            job_id: format!("{ns}-job"),
            config: StartConfig { source_type: "webdav".into(), source_id: source.clone(), session: 7, root_path: "/".into(), mode: "full".into(), initial_listing_json: None, force_recheck: false },
            status: Mutex::new(RemoteScanStatusDto {
                source_id: source.clone(), status: "degraded".into(), mode: "full".into(), generation: 1,
                checkpoint: None, last_success_at: None, error_code: Some("scanStorage".into()), processed: 0, total: 0,
                listing_phase: "pending".into(), directories_checked: 0, discovered_books: 0, discovery_complete: false,
                ready_books: 0, active_books: 0, pending_books: 0, retry_books: 0, blocked_books: 0,
                unsupported_books: 0, failed_books: 0, available_books: 0, waiting_books: 0, other_books: 0,
                view_revision: 0, source_state: String::new(), retry_not_before: None, failed_directories: 0, waiting_directories: 0,
            }),
            token: CancellationToken::new(), completion, control: Mutex::new(()),
        });
        jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
        let dto = remote_scan_status(source.clone()).unwrap();
        assert_eq!(dto.status, "degraded");
        assert_eq!(dto.directories_checked, 1);
        assert!(!dto.discovery_complete);
        assert_ne!(dto.listing_phase, "complete");
        assert!(dto.source_state.is_empty());
        jobs().lock().unwrap().remove(&source);
        let durable_dto = remote_scan_status(source.clone()).unwrap();
        assert!(!durable_dto.discovery_complete);
        assert_ne!(durable_dto.listing_phase, "complete");
        {
            let conn = db::get().lock().unwrap();
            assert!(!persistence::finalize_scan_fenced(&conn, &source, 1, &epoch, "/", "full", None, None).unwrap());
        }
        let complete = remote_scan_status(source.clone()).unwrap();
        assert_eq!(complete.status, "complete");
        assert!(complete.discovery_complete);
        assert_eq!(complete.listing_phase, "complete");
        for status in ["degraded", "paused", "failed", "running"] {
            job.status.lock().unwrap().status = status.into();
            jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
            let dto = remote_scan_status(source.clone()).unwrap();
            assert!(!dto.discovery_complete, "{status}");
            assert_ne!(dto.listing_phase, "complete", "{status}");
            jobs().lock().unwrap().remove(&source);
        }
        {
            let conn = db::get().lock().unwrap();
            conn.execute_batch("ALTER TABLE remote_scan_run RENAME TO remote_scan_run_test_unavailable;").unwrap();
        }
        job.status.lock().unwrap().status = "complete".into();
        jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
        let missing_run = remote_scan_status(source.clone()).unwrap();
        assert_eq!(missing_run.status, "degraded");
        assert!(!missing_run.discovery_complete);
        assert_ne!(missing_run.listing_phase, "complete");
        assert!(missing_run.source_state.is_empty());
        jobs().lock().unwrap().remove(&source);
        {
            let conn = db::get().lock().unwrap();
            conn.execute_batch("ALTER TABLE remote_scan_run_test_unavailable RENAME TO remote_scan_run;").unwrap();
            conn.execute("UPDATE remote_scan_run SET logical_scan_id=2 WHERE source_id=?1", [&source]).unwrap();
        }
        let mismatched = remote_scan_status(source.clone()).unwrap();
        assert!(!mismatched.discovery_complete);
        assert_ne!(mismatched.listing_phase, "complete");
        assert_eq!(mismatched.status, "degraded");
        assert!(mismatched.source_state.is_empty());
        {
            let conn = db::get().lock().unwrap();
            conn.execute("UPDATE remote_scan_run SET logical_scan_id=1 WHERE source_id=?1", [&source]).unwrap();
            conn.execute("UPDATE book_sources SET fingerprint=?1 WHERE id=?2", params![format!("{ns}-changed"), source]).unwrap();
        }
        job.status.lock().unwrap().status = "complete".into();
        jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
        let changed_source = remote_scan_status(source.clone()).unwrap();
        assert!(!changed_source.discovery_complete);
        assert_ne!(changed_source.listing_phase, "complete");
        assert_eq!(changed_source.status, "degraded");
        assert!(changed_source.source_state.is_empty());
        jobs().lock().unwrap().remove(&source);

        let partial_source = format!("{ns}-partial");
        {
            let conn = db::get().lock().unwrap();
            conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)", params![partial_source, format!("{ns}-partial-fp")]).unwrap();
            let partial_epoch = persistence::bind_scan_epoch(&conn, &partial_source, 1, "/", 8).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&partial_source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&partial_source]).unwrap();
            persistence::stage_listing_page_verified(&conn, &partial_source, "/", &[], 1, "root", RemoteAssetKind::ContainerDir, false, &partial_epoch, true, false).unwrap();
            assert!(persistence::finalize_scan_fenced(&conn, &partial_source, 1, &partial_epoch, "/", "full", Some("partialDirectories"), None).unwrap());
        }
        let partial = remote_scan_status(partial_source).unwrap();
        assert_eq!(partial.status, "degraded");
        assert_eq!(partial.source_state, "PARTIAL");
        assert!(!partial.discovery_complete);
        assert_ne!(partial.listing_phase, "complete");
    }

    #[test]
    fn stop_confirmation_requires_worker_exit_and_reports_timeout_or_panic() {
        let completion = Arc::new(ScanCompletion::default());
        assert!(completion.wait(Duration::from_millis(1)).is_err());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_completion = Arc::clone(&completion);
        let worker = std::thread::spawn(move || {
            let _guard = ScanCompletionGuard(worker_completion);
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        assert!(completion.wait(Duration::from_millis(1)).is_err());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(completion.wait(Duration::from_millis(1)).is_ok());

        let failed = Arc::new(ScanCompletion::default());
        let failed_worker = Arc::clone(&failed);
        let _ = std::thread::spawn(move || {
            let _guard = ScanCompletionGuard(failed_worker);
            panic!("test worker failure");
        })
        .join();
        assert!(failed.wait(Duration::from_millis(1)).is_err());
    }

    #[test]
    fn stop_confirmation_includes_only_matching_source_cover_workers() {
        let source = "test-stop-cover:with-colon";
        let key = format!("{source}:123");
        cover_workers()
            .lock()
            .unwrap()
            .workers
            .insert(key.clone(), true);
        assert!(wait_for_cover_workers(source, Duration::from_millis(1)).is_err());
        assert!(wait_for_cover_workers("test-stop-cover", Duration::from_millis(1)).is_ok());
        cover_workers().lock().unwrap().workers.remove(&key);
        cover_workers_changed().notify_all();
        assert!(wait_for_cover_workers(source, Duration::from_millis(1)).is_ok());
    }

    #[test]
    fn cover_worker_activity_reflects_only_live_worker_set() {
        assert!(!cover_worker_set_is_active(&HashMap::new()));
        let workers = HashMap::from([("source-a:1".to_string(), true)]);
        assert!(cover_worker_set_is_active(&workers));
        let waiting_workers = HashMap::from([("source-a:1".to_string(), false)]);
        assert!(!cover_worker_set_is_active(&waiting_workers));
    }

    #[test]
    fn cover_exit_barrier_defers_wakes_until_exit_is_cancelled() {
        let mut state = CoverWorkerState::default();
        assert!(!state.begin_exit_barrier(1));

        assert!(!state.admit_wake("exit-barrier-source", 77));
        assert!(state.workers.is_empty());
        assert_eq!(
            state.deferred_wakes,
            HashSet::from([("exit-barrier-source".to_string(), 77)])
        );

        let deferred = state.end_exit_barrier(1);
        assert_eq!(deferred.len(), 1);
        assert!(state.admit_wake("exit-barrier-source", 77));
        assert_eq!(state.workers.get("exit-barrier-source:77"), Some(&true));

        let mut active = CoverWorkerState::default();
        active.workers.insert("existing:1".into(), true);
        assert!(active.begin_exit_barrier(2));
        assert!(!active.admit_wake("new", 2));
        assert_eq!(active.workers.len(), 1);
    }

    #[test]
    fn late_exit_barrier_begin_after_cancel_is_ignored() {
        let mut state = CoverWorkerState::default();

        // The Dart timeout path may issue end before a queued native begin is
        // dispatched. A completed request id makes that late begin inert.
        assert!(state.end_exit_barrier(7).is_empty());
        assert!(!state.begin_exit_barrier(7));
        assert!(!state.exit_barrier);
        assert!(state.admit_wake("late-begin-source", 77));
        assert!(state.workers.contains_key("late-begin-source:77"));
    }

    #[test]
    fn provider_budget_wait_is_inactive_during_sleep_and_keeps_stop_barrier() {
        let source = format!("test-cover-budget-wait:{:?}", std::thread::current().id());
        let key = format!("{source}:1");
        cover_workers()
            .lock()
            .unwrap()
            .workers
            .insert(key.clone(), true);

        let lease_released = std::cell::Cell::new(false);
        let waited = wait_for_provider_budget_decision(
            &key,
            crate::remote_scan::provider_budget::BudgetDecision::WaitUntil(120),
            || 100,
            || lease_released.set(true),
            |duration| {
                assert_eq!(duration, Duration::from_millis(20));
                assert!(
                    lease_released.get(),
                    "durable lease must be released before sleep"
                );
                let workers = cover_workers().lock().unwrap();
                assert_eq!(workers.workers.get(&key), Some(&false));
                assert!(!cover_worker_set_is_active(&workers.workers));
                assert!(source_has_cover_worker(&workers.workers, &source));
                drop(workers);
                assert!(wait_for_cover_workers(&source, Duration::ZERO).is_err());
            },
        );

        assert!(waited);
        assert!(lease_released.get());
        assert!(wait_for_cover_workers(&source, Duration::ZERO).is_err());
        set_cover_worker_active(&key, true);
        let workers = cover_workers().lock().unwrap();
        assert_eq!(workers.workers.get(&key), Some(&true));
        drop(workers);
        remove_cover_worker(&key);
    }

    #[test]
    fn cover_worker_guard_clears_activity_when_worker_unwinds() {
        let key = format!(
            "test-cover-guard-unwind:{:?}:1",
            std::thread::current().id()
        );
        cover_workers()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .workers
            .insert(key.clone(), true);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CoverWorkerGuard(key.clone());
            panic!("test cover worker panic");
        }));

        assert!(result.is_err());
        assert!(!cover_workers()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .workers
            .contains_key(&key));
    }

    #[test]
    fn stop_confirmation_waiter_wakes_when_cover_worker_exits() {
        let source = "test-stop-cover-wake";
        let key = format!("{source}:123");
        cover_workers()
            .lock()
            .unwrap()
            .workers
            .insert(key.clone(), true);
        let (result_tx, result_rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            result_tx
                .send(wait_for_cover_workers(source, Duration::from_secs(2)))
                .unwrap();
        });
        assert!(matches!(
            result_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        cover_workers().lock().unwrap().workers.remove(&key);
        cover_workers_changed().notify_all();
        assert!(result_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_ok());
        waiter.join().unwrap();
    }

    #[test]
    fn stop_confirmation_hides_terminal_states_until_all_workers_finish() {
        for (terminal, pending) in [
            ("paused", "pausing"),
            ("cancelled", "cancelling"),
            ("complete", "running"),
            ("failed", "running"),
        ] {
            assert_eq!(visible_scan_status(terminal, false, false), pending);
            assert_eq!(visible_scan_status(terminal, true, true), terminal);
            assert_eq!(visible_scan_status(terminal, true, false), terminal);
        }
    }

    #[test]
    fn stop_confirmation_blocks_new_generation_until_old_worker_is_done() {
        assert!(existing_worker_blocks_start("paused", false, false));
        assert!(existing_worker_blocks_start("cancelled", false, false));
        assert!(existing_worker_blocks_start("complete", false, false));
        assert!(existing_worker_blocks_start("running", true, false));
        assert!(!existing_worker_blocks_start("running", false, false));
        assert!(!existing_worker_blocks_start("paused", true, true));
    }

    #[test]
    fn stop_confirmation_panicked_worker_is_terminal_only_after_cover_exits() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("stop-panicked-worker");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-panicked");
        db::get().lock().unwrap().execute(
            "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'sftp','fixture','/','fixture-fingerprint')",
            [&source],
        ).unwrap();
        db::get().lock().unwrap().execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)",
            [&source],
        ).unwrap();
        let job = Arc::new(ScanJob {
            job_id: "test-job".into(),
            config: StartConfig {
                source_type: "sftp".into(),
                source_id: source.clone(),
                session: 1,
                root_path: "/".into(),
                mode: "full".into(),
                initial_listing_json: None,
                force_recheck: false,
            },
            status: Mutex::new(RemoteScanStatusDto {
                source_id: source.clone(),
                status: "running".into(),
                mode: "full".into(),
                generation: 1,
                checkpoint: None,
                last_success_at: None,
                error_code: None,
                processed: 0,
                total: 0,
                listing_phase: "pending".into(),
                directories_checked: 0,
                discovered_books: 0,
                discovery_complete: false,
                ready_books: 0,
                active_books: 0,
                pending_books: 0,
                retry_books: 0,
                blocked_books: 0,
                unsupported_books: 0,
                failed_books: 0,
                available_books: 0,
                waiting_books: 0,
                other_books: 0,
                view_revision: 0,
        source_state: String::new(),
        retry_not_before: None,
        failed_directories: 0,
        waiting_directories: 0,
            }),
            token: CancellationToken::new(),
            completion: Arc::new(ScanCompletion::default()),
            control: Mutex::new(()),
        });
        jobs()
            .lock()
            .unwrap()
            .insert(source.clone(), Arc::clone(&job));
        let completion = Arc::clone(&job.completion);
        let panic_job = Arc::clone(&job);
        let worker = std::thread::spawn(move || {
            let _guard = ScanCompletionGuard(completion);
            let _status = panic_job.status.lock().unwrap();
            panic!("simulated worker failure");
        });
        assert!(worker.join().is_err());
        assert!(job.completion.wait(Duration::from_millis(1)).is_err());
        let key = format!("{source}:123");
        cover_workers()
            .lock()
            .unwrap()
            .workers
            .insert(key.clone(), true);
        assert_eq!(
            remote_scan_status(source.clone()).unwrap().status,
            "running"
        );
        assert_eq!(
            start_job(job.config.clone(), true).unwrap_err(),
            "previous scan stop is not confirmed"
        );
        cover_workers().lock().unwrap().workers.remove(&key);
        cover_workers_changed().notify_all();
        let status = remote_scan_status(source.clone()).unwrap();
        assert_eq!(status.status, "failed");
        assert_eq!(status.error_code.as_deref(), Some("workerPanic"));
        assert!(remote_scan_cancel(source.clone()).is_err());
        assert!(remote_scan_pause(source.clone()).is_err());
        assert_eq!(remote_scan_status(source.clone()).unwrap().status, "failed");
        // No live session is registered in this fixture. Reaching the adapter
        // error proves the panic no longer blocks the retry at the stop gate.
        assert_eq!(
            start_job(job.config.clone(), true).unwrap_err(),
            "remote session unavailable"
        );
        let persisted: String = db::get()
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM remote_scan_state WHERE source_id=?1",
                [&source],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(persisted, "interrupted");
        jobs().lock().unwrap().remove(&source);
    }

    #[test]
    fn stop_confirmation_pause_waits_for_blocked_worker_and_rejects_racing_control() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("stop-confirmation");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        {
            let conn = db::get().lock().unwrap();
            conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'sftp','fixture','/',?2)", params![source,format!("{ns}-fp")]).unwrap();
            persistence::bind_scan_epoch(&conn, &source, 1, "/", 1).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'sftp','/','full',1,'running',1)", [&source]).unwrap();
        }
        let job = Arc::new(ScanJob {
            job_id: "test-job".into(),
            config: StartConfig {
                source_type: "sftp".into(),
                source_id: source.clone(),
                session: 1,
                root_path: "/".into(),
                mode: "full".into(),
                initial_listing_json: None,
                force_recheck: false,
            },
            status: Mutex::new(RemoteScanStatusDto {
                source_id: source.clone(),
                status: "running".into(),
                mode: "full".into(),
                generation: 1,
                checkpoint: None,
                last_success_at: None,
                error_code: None,
                processed: 0,
                total: 0,
                listing_phase: "pending".into(),
                directories_checked: 0,
                discovered_books: 0,
                discovery_complete: false,
                ready_books: 0,
                active_books: 0,
                pending_books: 0,
                retry_books: 0,
                blocked_books: 0,
                unsupported_books: 0,
                failed_books: 0,
                available_books: 0,
                waiting_books: 0,
                other_books: 0,
                view_revision: 0,
        source_state: String::new(),
        retry_not_before: None,
        failed_directories: 0,
        waiting_directories: 0,
            }),
            token: CancellationToken::new(),
            completion: Arc::new(ScanCompletion::default()),
            control: Mutex::new(()),
        });
        jobs()
            .lock()
            .unwrap()
            .insert(source.clone(), Arc::clone(&job));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let completion = Arc::clone(&job.completion);
        let worker = std::thread::spawn(move || {
            let _guard = ScanCompletionGuard(completion);
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        let (pause_tx, pause_rx) = mpsc::channel();
        let pause_source = source.clone();
        let pause_thread = std::thread::spawn(move || {
            pause_tx.send(remote_scan_pause(pause_source)).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !job.token.is_cancelled() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(job.token.is_cancelled());
        while job.status.lock().unwrap().status != "paused" && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(job.status.lock().unwrap().status, "paused");
        // A concurrent resume is rejected; the stop call cannot complete while
        // the actual worker is still held at its deterministic barrier.
        assert!(remote_scan_resume(source.clone()).is_err());
        assert!(matches!(
            pause_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        let status = remote_scan_status(source.clone()).unwrap();
        assert_eq!(status.status, "pausing");
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(pause_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .is_ok());
        pause_thread.join().unwrap();
        assert_eq!(remote_scan_status(source.clone()).unwrap().status, "paused");
        jobs().lock().unwrap().remove(&source);

        // The durable state is terminal now. A second stop cannot persist;
        // it must still wait for the already-cancelled worker to exit.
        let mut failed_status = job.status.lock().unwrap().clone();
        failed_status.status = "running".into();
        let failing_job = Arc::new(ScanJob { job_id: format!("{ns}-failure"), config: job.config.clone(), status: Mutex::new(failed_status), token: CancellationToken::new(), completion: Arc::new(ScanCompletion::default()), control: Mutex::new(()) });
        jobs().lock().unwrap().insert(source.clone(), Arc::clone(&failing_job));
        let (release_tx, release_rx) = mpsc::channel();
        let completion = Arc::clone(&failing_job.completion);
        let worker = std::thread::spawn(move || { let _guard = ScanCompletionGuard(completion); release_rx.recv().unwrap(); });
        let (result_tx, result_rx) = mpsc::channel();
        let failing_source = source.clone();
        let stopper = std::thread::spawn(move || { result_tx.send(remote_scan_pause(failing_source)).unwrap(); });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !failing_job.token.is_cancelled() && Instant::now() < deadline { std::thread::yield_now(); }
        assert!(failing_job.token.is_cancelled());
        assert!(matches!(result_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        release_tx.send(()).unwrap(); worker.join().unwrap();
        assert!(result_rx.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
        stopper.join().unwrap();
        assert_eq!(failing_job.status.lock().unwrap().status, "degraded");
        jobs().lock().unwrap().remove(&source);
    }

    struct CoverAdapter {
        started: mpsc::Sender<()>,
        alias: Option<String>,
    }

    impl RemoteProviderAdapter for CoverAdapter {
        fn list(
            &self,
            _path: &str,
            _cursor: Option<&str>,
        ) -> Result<(Vec<crate::remote_scan::model::RemoteEntry>, Option<String>), RemoteScanError>
        {
            Err(RemoteScanError::Unsupported)
        }
        fn read_range(
            &self,
            _path: &str,
            _offset: u64,
            _length: u64,
        ) -> Result<Vec<u8>, RemoteScanError> {
            let _ = self.started.send(());
            Ok(vec![1, 2, 3])
        }
        fn read_file_limited(
            &self,
            _path: &str,
            _max_bytes: u64,
        ) -> Result<Vec<u8>, RemoteScanError> {
            panic!("safe cover worker must never fall back to a whole-book read")
        }
        fn normalize_path(&self, path: &str) -> String {
            normalize_path(path)
        }
        fn cache_path(&self, _logical_path: &str) -> Option<String> {
            self.alias.clone()
        }
        fn capabilities(
            &self,
            _path: &str,
            _fingerprint: &str,
        ) -> Result<RemoteCapabilities, RemoteScanError> {
            Ok(RemoteCapabilities {
                range_read: true,
                pagination: false,
            })
        }
    }

    #[test]
    fn real_safe_cover_worker_uses_shared_governor_and_only_range_reads() {
        let governor = blocking_request_governor();
        let held = [
            governor.acquire(RequestPriority::Foreground).unwrap(),
            governor.acquire(RequestPriority::Foreground).unwrap(),
            governor.acquire(RequestPriority::Foreground).unwrap(),
        ];
        let (started_tx, started_rx) = mpsc::channel();
        let task = CoverTask {
            source_id: "cover-source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "fingerprint".into(),
            profile: "default".into(),
            generation: 0,
            session_epoch: String::new(),
            queue_order: 0,
        };
        let worker = std::thread::spawn(move || {
            fetch_safe_cover_partial(
                &CoverAdapter {
                    started: started_tx,
                    alias: None,
                },
                &task,
            )
        });
        assert!(started_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(held);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn range_unavailable_remains_placeholder_without_whole_book_fallback() {
        struct NoRange;
        impl RemoteProviderAdapter for NoRange {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(&self, _: &str, _: u64, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("range read must not start")
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("whole-book fallback is forbidden")
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<RemoteCapabilities, RemoteScanError> {
                Ok(RemoteCapabilities::default())
            }
        }
        let task = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "fp".into(),
            profile: "default".into(),
            generation: 0,
            session_epoch: String::new(),
            queue_order: 0,
        };
        assert_eq!(
            fetch_safe_cover_partial(&NoRange, &task).unwrap_err(),
            RemoteScanError::RangeUnavailable
        );
    }

    #[test]
    fn initial_scan_path_preserves_configured_root_and_defaults_to_root() {
        assert_eq!(initial_scan_path("/books"), "/books");
        assert_eq!(initial_scan_path("books"), "/books");
        assert_eq!(initial_scan_path(""), "/");
        assert_eq!(initial_scan_path("/"), "/");
    }

    #[test]
    fn failed_persisted_scan_forces_a_new_full_scan() {
        assert_eq!(
            effective_scan_mode("incremental", None, false, false),
            "full"
        );
        assert_eq!(
            effective_scan_mode("incremental", Some("Failed"), true, false),
            "full"
        );
        assert_eq!(
            effective_scan_mode("incremental", Some("Cancelled"), true, false),
            "full"
        );
        assert_eq!(
            effective_scan_mode("incremental", Some("Succeeded"), true, false),
            "incremental"
        );
        assert_eq!(
            effective_scan_mode("incremental", Some("Running"), true, false),
            "full"
        );
        assert_eq!(
            effective_scan_mode("incremental", Some("Failed"), true, true),
            "full"
        );
    }

    #[test]
    fn successful_legacy_state_without_full_baseline_forces_full_scan() {
        assert_eq!(
            effective_scan_mode("incremental", Some("Succeeded"), false, false),
            "full"
        );
        assert_eq!(
            effective_scan_mode("full", Some("Succeeded"), false, false),
            "full"
        );
    }

    #[test]
    fn durable_progress_counts_live_canonical_dependencies_only() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE remote_cover_dependency(
                book_key TEXT NOT NULL,
                dependency_path TEXT NOT NULL,
                status TEXT NOT NULL
             );
             CREATE TABLE library_index(
                source_id TEXT NOT NULL,
                path TEXT NOT NULL,
                deleted INTEGER NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_cover_dependency VALUES
             ('quark|s1|/live','/live.cbz','partial_ready'),
             ('quark|s1|/live','opaque-fid','cache_alias'),
             ('quark|s1|/gone','/gone.cbz','placeholder'),
             ('webdav|other|/unrelated','/unrelated.cbz','partial_ready')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_index VALUES
             ('s1','/live.cbz',0),
             ('s1','/gone.cbz',1),
             ('other','/unrelated.cbz',0)",
            [],
        )
        .unwrap();

        assert_eq!(
            durable_cover_progress_on(&conn, "s1", "quark|s1|%"),
            Some((1, 1))
        );
    }

    #[test]
    fn remote_cover_setting_defaults_on_and_accepts_persisted_boolean_values() {
        assert!(parse_bool_setting(None));
        assert!(parse_bool_setting(Some("true".into())));
        assert!(parse_bool_setting(Some("1".into())));
        assert!(parse_bool_setting(Some("\"true\"".into())));
        assert!(!parse_bool_setting(Some("false".into())));
        assert!(!parse_bool_setting(Some("0".into())));
        assert!(!parse_bool_setting(Some("\"false\"".into())));
        assert!(parse_bool_setting(Some("unexpected".into())));
    }

    #[test]
    fn opaque_provider_cover_cache_keeps_a_provider_id_alias() {
        let (started, _) = mpsc::channel();
        let adapter = CoverAdapter {
            started,
            alias: Some("opaque-fid".into()),
        };
        assert_eq!(
            cover_cache_paths(&adapter, "/series/book.cbz"),
            vec!["/series/book.cbz", "opaque-fid"]
        );
    }

    #[test]
    fn archive_cover_fetch_decodes_a_page_instead_of_returning_zip_bytes() {
        struct MemoryArchive {
            bytes: Vec<u8>,
        }
        impl RemoteProviderAdapter for MemoryArchive {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(
                &self,
                _: &str,
                offset: u64,
                length: u64,
            ) -> Result<Vec<u8>, RemoteScanError> {
                let start = offset as usize;
                let end = start.saturating_add(length as usize).min(self.bytes.len());
                if start >= self.bytes.len() {
                    return Ok(Vec::new());
                }
                Ok(self.bytes[start..end].to_vec())
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                Err(RemoteScanError::Unsupported)
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<RemoteCapabilities, RemoteScanError> {
                Ok(RemoteCapabilities {
                    range_read: true,
                    pagination: false,
                })
            }
        }

        let image = image::RgbaImage::from_pixel(3, 4, image::Rgba([20, 40, 60, 255]));
        let mut image_bytes = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut image_bytes, image::ImageFormat::Png)
            .unwrap();
        let mut archive = io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut archive);
            writer
                .start_file("page1.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            use io::Write;
            writer.write_all(image_bytes.get_ref()).unwrap();
            writer.finish().unwrap();
        }
        let archive_bytes = archive.into_inner();
        let archive_len = archive_bytes.len() as u64;
        let adapter = Arc::new(MemoryArchive {
            bytes: archive_bytes,
        });
        let decoded = fetch_remote_cover_image_with_dimensions(
            adapter,
            "/opaque-fid",
            "book.cbz",
            Some(archive_len),
            "fp",
            RemoteAssetKind::ArchiveFile,
            None,
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            0,
            None,
            CoverFetchTrace {
                source_id: "cover-contract-source",
                asset_id: "/opaque-fid",
            },
        )
        .unwrap();
        assert_eq!((decoded.width, decoded.height), (340, 480));
        assert_eq!(decoded.rgba.len(), 340 * 480 * 4);
    }

    #[test]
    fn image_folder_cover_fetch_reads_the_first_image_entry() {
        struct MemoryImage {
            bytes: Vec<u8>,
        }
        impl RemoteProviderAdapter for MemoryImage {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(
                &self,
                _: &str,
                offset: u64,
                length: u64,
            ) -> Result<Vec<u8>, RemoteScanError> {
                let start = offset as usize;
                let end = start.saturating_add(length as usize).min(self.bytes.len());
                Ok(self.bytes.get(start..end).unwrap_or_default().to_vec())
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                Err(RemoteScanError::Unsupported)
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<RemoteCapabilities, RemoteScanError> {
                Ok(RemoteCapabilities {
                    range_read: true,
                    pagination: false,
                })
            }
        }

        let image = image::RgbaImage::from_pixel(5, 6, image::Rgba([120, 80, 40, 255]));
        let mut image_bytes = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut image_bytes, image::ImageFormat::Png)
            .unwrap();
        let image_bytes = image_bytes.into_inner();
        let image_len = image_bytes.len() as u64;
        let decoded = fetch_remote_cover_image_with_dimensions(
            Arc::new(MemoryImage { bytes: image_bytes }),
            "/folder",
            "folder",
            None,
            "folder-fp",
            RemoteAssetKind::ImageFolder,
            Some((
                "/folder/page1.png".into(),
                Some(image_len),
                "page-fp".into(),
            )),
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            0,
            None,
            CoverFetchTrace {
                source_id: "cover-contract-source",
                asset_id: "/folder/page1.png",
            },
        )
        .unwrap();
        assert_eq!((decoded.width, decoded.height), (340, 480));
    }

    /// ③-1 契约：窗口阶梯必须"由小到大、最后一跳覆盖整个文件"，只有超过硬上限
    /// 才拒绝。旧实现在 32MB 处直接当"封面不可得"，这里断言它不会再回来。
    #[test]
    fn cover_window_ladder_is_bounded_and_never_gives_up_early() {
        let small = 8 * 1024 * 1024;
        assert_eq!(cover_read_windows(small), Some(vec![small]));

        let medium = 40 * 1024 * 1024;
        assert_eq!(
            cover_read_windows(medium),
            Some(vec![COVER_HEAD_BYTES, medium])
        );

        let large = 100 * 1024 * 1024;
        assert_eq!(
            cover_read_windows(large),
            Some(vec![COVER_HEAD_BYTES, COVER_HEAD_MAX_BYTES, large])
        );

        assert_eq!(
            cover_read_windows(COVER_FETCH_LIMIT_BYTES),
            Some(vec![
                COVER_HEAD_BYTES,
                COVER_HEAD_MAX_BYTES,
                COVER_FETCH_LIMIT_BYTES,
            ])
        );
        assert_eq!(cover_read_windows(COVER_FETCH_LIMIT_BYTES + 1), None);
        assert_eq!(cover_read_windows(0), None);
    }

    /// 长条源只取顶部一条带；普通比例页面保持既有的中心裁剪。
    #[test]
    fn long_strip_cover_takes_the_top_band_only() {
        assert_eq!(cover_top_band_crop(800, 1200, 340, 480), None);

        let (x, y, w, h) = cover_top_band_crop(800, 20_000, 340, 480).unwrap();
        assert_eq!((x, y, w), (0.0, 0.0, 1.0));
        let expected = (480.0 / 340.0) / (20_000.0 / 800.0);
        assert!(
            (h - expected).abs() < 1e-9,
            "band height must match the cover aspect"
        );
        assert!(h < 0.06, "the band must come from the top, not the middle");

        assert_eq!(cover_top_band_crop(0, 20_000, 340, 480), None);
    }

    /// 具体失败码必须落在白名单内；provider / 解码器原文永远折叠成 `malformed`。
    #[test]
    fn cover_failure_codes_stay_inside_the_safe_allowlist() {
        for code in COVER_REASONS {
            assert_eq!(safe_malformed_code(code), code);
        }
        assert_eq!(safe_malformed_code("HTTP 403 token=secret"), "malformed");
        assert_eq!(
            error_code(&RemoteScanError::MalformedResponse(
                "https://cdn.example.com/x?sign=abc".into()
            )),
            "malformed"
        );
        assert_eq!(
            error_code(&cover_reason(COVER_REASON_PARTIAL_DECODE)),
            COVER_REASON_PARTIAL_DECODE
        );
    }

    /// 归档/PDF"打不开"的安全细分：**原生库缺失**（部署问题）必须与文件本身的问题分开，
    /// 且分类结果绝不能夹带原文（③-1 真实数据复测：缺 pdfium.dll 时全部失败样本
    /// 落进同一个笼统码，无法自证）。
    #[test]
    fn archive_open_failures_separate_missing_native_lib_from_document_errors() {
        // 用**同一个常量**拼夹具：文案改了这里跟着改，分类不会静默失效。
        let missing = anyhow::anyhow!(
            "{}，请将 pdfium.dll 放在 RCH.exe 同目录。bind failed",
            crate::document::pdf::PDFIUM_LOAD_FAILURE_MARKER
        );
        assert_eq!(
            error_code(&cover_open_reason(&missing)),
            COVER_REASON_NATIVE_LIB_MISSING
        );

        let broken = anyhow::anyhow!("invalid zip directory: offset out of range");
        assert_eq!(
            error_code(&cover_open_reason(&broken)),
            COVER_REASON_DOCUMENT_OPEN
        );

        // 2026-09-21 回归（真机 `4.pdf`）：pdfium **库内错误**文案里也含 "pdfium"，
        // 绝不能被当成"部署缺库"（否则会把排查引向 dll，而实际是文件/渲染问题）。
        for library_error in [
            "PdfiumLibraryInternalError(FormatError)",
            "PdfiumError: page render failed (pdfium internal)",
            "pdfium: data format error while loading page 0",
        ] {
            assert_eq!(
                error_code(&cover_open_reason(&anyhow::anyhow!(library_error))),
                COVER_REASON_DOCUMENT_OPEN,
                "库内错误不得被标成缺库: {library_error}"
            );
        }

        // 安全性质：分类结果里不得出现原文片段。
        let classified = format!("{:?}", cover_open_reason(&missing));
        assert!(
            !classified.contains("放在 RCH.exe") && !classified.contains("bind failed"),
            "分类结果不得夹带原文: {classified}"
        );
    }

    /// ③ MOBI 实测：`page_bytes(0)` 可能**不是图片**（KF8/AZW3 的 CSS/HTML 资源记录
    /// 被 `image_records()` 的黑名单漏进来）。封面必须退到第一张真正可解码的页；
    /// 一页都不可解码时仍要给**具体**失败码，不能静默成功。
    #[test]
    fn cover_falls_back_to_the_first_decodable_page() {
        struct FakeBook {
            pages: Vec<Vec<u8>>,
        }
        impl crate::document::Document for FakeBook {
            fn page_count(&self) -> u32 {
                self.pages.len() as u32
            }
            fn page_bytes(&self, index: u32) -> anyhow::Result<Vec<u8>> {
                self.pages
                    .get(index as usize)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("越界"))
            }
        }

        let image = image::RgbaImage::from_pixel(4, 6, image::Rgba([10, 20, 30, 255]));
        let mut encoded = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();

        let book = FakeBook {
            pages: vec![
                b"<!DOCTYPE html><html>not an image</html>".to_vec(),
                b"BM\x36\x00\x00\x00".to_vec(), // BMP：可命名，但当前构建不可解码
                encoded.into_inner(),
            ],
        };
        let cover = decode_first_usable_page(
            &book,
            0,
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            None,
            COVER_PAGE_SCAN_LIMIT,
        )
        .expect("第三页是可解码 PNG，应作为封面");
        assert_eq!((cover.width, cover.height), (340, 480));

        let broken = FakeBook {
            pages: vec![b"<html>".to_vec(), b"not an image".to_vec()],
        };
        let outcome = decode_first_usable_page(
            &broken,
            0,
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            None,
            COVER_PAGE_SCAN_LIMIT,
        );
        match outcome {
            Ok(_) => panic!("没有任何可解码页时不得判为成功"),
            Err(error) => assert_eq!(error_code(&error), COVER_REASON_DECODE),
        }
    }

    /// 第 79 轮续 3：扫页上限按格式取 —— PDF 收紧（真机：长条扫描本扫四页就能吃掉
    /// 10–24 MB、几十秒），其它格式保持既有契约（KF8/AZW3 的记录可能不是图片）。
    #[test]
    fn pdf_cover_scan_limit_is_tighter_than_other_archives() {
        assert_eq!(cover_page_scan_limit("pdf"), COVER_PDF_PAGE_SCAN_LIMIT);
        assert_eq!(cover_page_scan_limit("archive"), COVER_PAGE_SCAN_LIMIT);
        assert!(
            COVER_PDF_PAGE_SCAN_LIMIT < COVER_PAGE_SCAN_LIMIT,
            "PDF 必须比其它归档更紧，否则封面读取预算仍会被烧穿"
        );
    }

    #[test]
    fn local_cover_matches_only_same_version_and_selection() {
        let _guard = crate::test_globals::db_test_lock();
        let key = crate::remote_scan::cover_model::CoverJobKey {
            source_id: format!("reuse-{}", std::process::id()),
            asset_id: "book".into(),
            content_revision: "v1".into(),
            selection_revision: "page:2".into(),
            profile: "170x240@1".into(),
        };
        let src = &key.source_id;
        crate::cache::remote_cover_cache_write(
            src,
            "book",
            "v1",
            "page:2",
            "340x480@1",
            340,
            480,
            &vec![77; 340 * 480 * 4],
        )
        .unwrap();
        let image = local_cover_for_job(&key).unwrap();
        assert_eq!((image.width, image.height), (170, 240));
        assert_eq!(image.rgba, vec![77; 170 * 240 * 4]);
        for i in 0..6 {
            let mut other = key.clone();
            match i {
                0 => other.source_id.push_str("2"),
                1 => other.asset_id.push_str("2"),
                2 => other.content_revision.push_str("2"),
                3 => other.selection_revision.push_str("2"),
                4 => other.profile = "510x720@1".into(),
                _ => other.content_revision.clear(),
            }
            assert!(local_cover_for_job(&other).is_none());
        }
        crate::cache::remote_cover_cache_delete(src, "book", "v1", "page:2", "340x480@1").unwrap();
    }

    /// 第 79 轮续7（用户确认）：扫描/预览建封面任务用的 profile 必须跟随设置
    /// `coverQuality`。真机证据：固定 340 档时，586 本 PDF 里 340 ready 142 本而
    /// 卡片要的 170 档只有 42 本 ⇒ 抓回来的图卡片用不上。
    #[test]
    fn scan_cover_profile_follows_cover_quality_setting() {
        let _guard = crate::test_globals::db_test_lock();
        let conn = db::get().lock().unwrap();
        let setting = "coverQuality";
        // 用 RAII 保证断言失败时也能恢复：旧写法靠函数末尾的 `set(restore)`，
        // 中途任一条断言失败就漏改设置（会把改过的值留给下一条用例）。
        // 声明顺序很重要：setting 必须在 conn **之后** ⇒ 它先 drop，不会重入。
        let scoped = crate::test_globals::ScopedSetting::capture(&conn, setting);

        scoped.set(Some("low"));
        assert_eq!(cover_quality_profile_on(&conn), "170x240@1");
        scoped.set(Some("high"));
        assert_eq!(cover_quality_profile_on(&conn), "510x720@1");
        scoped.set(Some("medium"));
        assert_eq!(
            cover_quality_profile_on(&conn),
            crate::remote_scan::cover_store::DEFAULT_COVER_PROFILE
        );
        scoped.set(None);
        assert_eq!(
            cover_quality_profile_on(&conn),
            "170x240@1",
            "设置缺失时与 Flutter 默认低档一致"
        );
        // 恢复由 scoped 的 Drop 完成，不需要手工 set(restore)
    }

    /// ② 策略：**可修复的失败**必须拿到 6h 长期补偿资格，否则永久结案、永不自愈
    /// （③-1 实测：缺 `pdfium.dll` 导致 267 本 PDF 封面全灭，却因"永久失败"永不重试）。
    /// 同时守住两张表不漂移，并确认真正不可得的失败仍保持永久失败（不会无限重试）。
    #[test]
    fn fixable_cover_failures_earn_a_long_retry_episode() {
        // 1) 可重试封面码 ⊆ 已登记原因码
        for code in COVER_RETRYABLE_REASONS {
            assert!(
                COVER_REASONS.contains(&code),
                "可重试码 {code} 不在 COVER_REASONS 白名单里"
            );
        }
        // 2) provider 可重试码确实是分类器能产出的码
        for (message, expected) in [
            ("429 too many requests", "provider:rateLimited"),
            ("request timed out", "provider:timeout"),
            ("401 unauthorized", "provider:unauthorized"),
            ("403 Forbidden", "provider:forbidden"),
        ] {
            assert_eq!(provider_failure_code(message), expected);
            assert!(PROVIDER_RETRYABLE_CODES.contains(&expected));
        }

        // 3) 部署 / 策略上限类 ⇒ 可重试（由白名单驱动，避免手抄漏项）
        for code in COVER_RETRYABLE_REASONS {
            assert!(
                long_retry_is_retryable(&cover_reason(code)),
                "{code} 属于可修复失败，应获得长期补偿"
            );
        }
        // 4) 账号 / 会话级 provider 子原因 ⇒ 可重试
        assert!(long_retry_is_retryable(&RemoteScanError::Provider(
            "429 too many requests".into()
        )));
        assert!(long_retry_is_retryable(&RemoteScanError::Provider(
            "request timed out".into()
        )));
        assert!(long_retry_is_retryable(&RemoteScanError::TransientNetwork(
            "network".into()
        )));

        // 5) 真正不可得的失败仍必须永久失败（不能退化成无限重试）
        for terminal in [
            COVER_REASON_DOCUMENT_OPEN,
            COVER_REASON_PAGE_RENDER,
            COVER_REASON_DECODE,
            COVER_REASON_SIZE_MISSING,
        ] {
            assert!(
                !long_retry_is_retryable(&cover_reason(terminal)),
                "{terminal} 不应获得长期补偿"
            );
        }
        assert!(!long_retry_is_retryable(&RemoteScanError::Provider(
            "404 not found".into()
        )));
        assert!(!long_retry_is_retryable(&RemoteScanError::Unsupported));
    }

    /// 第 60 轮实测回归：病态归档（尾部 233MB 的 EOCD 扫描）必须被**读取预算**挡住，
    /// 而不是拖着单线程 worker 把整条封面队列堵死。
    #[test]
    fn safe_http_class_only_returns_safe_classes() {
        // 只返回固定类别，绝不回显 provider 原文。
        assert_eq!(safe_http_class("服务器未按 Range 返回(HTTP 404)"), "404");
        assert_eq!(
            safe_http_class("range 请求失败: connection refused"),
            "range-bad"
        );
        assert_eq!(safe_http_class("HTTP 503 Service Unavailable"), "5xx");
        assert_eq!(safe_http_class("401 Unauthorized"), "401");
        assert_eq!(safe_http_class("403 Forbidden"), "403");
        assert_eq!(safe_http_class("请求超时 timeout"), "timeout");
        assert_eq!(safe_http_class("cover_read_queue_full"), "queue-full");
        assert_eq!(safe_http_class("某种未知错误"), "none");
        for m in [
            "404",
            "5xx",
            "range-bad",
            "none",
            "timeout",
            "queue-full",
            "401",
            "403",
            "429",
        ] {
            assert!(safe_http_class(m).len() <= 10);
        }
    }

    #[test]
    fn adapter_byte_source_stops_at_the_read_budget() {
        use std::sync::atomic::{AtomicU64, Ordering};

        struct SweepingAdapter {
            calls: AtomicU64,
        }
        impl RemoteProviderAdapter for SweepingAdapter {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(
                &self,
                _path: &str,
                _offset: u64,
                length: u64,
            ) -> Result<Vec<u8>, RemoteScanError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![0u8; length as usize])
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("封面路径不得整包读取")
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<crate::remote_scan::adapter::RemoteCapabilities, RemoteScanError>
            {
                Err(RemoteScanError::Unsupported)
            }
        }

        let budget = 64 * 1024;
        let adapter = Arc::new(SweepingAdapter {
            calls: AtomicU64::new(0),
        });
        let source = AdapterByteSource::with_budget(
            adapter.clone(),
            "/huge.zip".into(),
            512 * 1024 * 1024,
            budget,
        );
        let mut buf = vec![0u8; 16 * 1024];
        let mut offset = 0u64;
        let mut error = None;
        for _ in 0..1000 {
            match source.read_at(offset, &mut buf) {
                Ok(n) => offset += n as u64,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        let error = error.expect("超预算必须报错");
        assert!(
            error.to_string().contains("cover-read-budget"),
            "错误文案要能被 cover_open_reason 识别: {error}"
        );
        assert!(
            adapter.calls.load(Ordering::SeqCst) <= 8,
            "预算内最多几次网络读，实际 {}",
            adapter.calls.load(Ordering::SeqCst)
        );
        // 映射到具体失败码（而不是笼统的打开失败）
        let mapped = cover_open_reason(&anyhow::anyhow!("{error}"));
        assert_eq!(error_code(&mapped), COVER_REASON_READ_BUDGET);
    }

    /// 2026-09-21（用户决策"取消拒绝"）：**故意整本读**必须放行 ——
    /// 真机 82.6 MB 的 MOBI 惰性打开被拒后回退整本读，一次请求就该拿到全部字节，
    /// 而不是被 64 MiB 字节预算拒成 `cover_read_budget_exceeded`。
    /// 同时锁死绝对上限：超过 [`COVER_WHOLE_FILE_MAX_BYTES`] 的整本读仍要拒绝。
    #[test]
    fn deliberate_whole_file_read_bypasses_byte_budget_up_to_the_absolute_cap() {
        use std::sync::atomic::{AtomicU64, Ordering};

        struct FillingAdapter {
            calls: AtomicU64,
        }
        impl RemoteProviderAdapter for FillingAdapter {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(
                &self,
                _path: &str,
                _offset: u64,
                length: u64,
            ) -> Result<Vec<u8>, RemoteScanError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![7u8; length as usize])
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("封面路径不得走 read_file_limited")
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<crate::remote_scan::adapter::RemoteCapabilities, RemoteScanError>
            {
                Err(RemoteScanError::Unsupported)
            }
        }

        let budget = 64 * 1024; // 远小于文件长度
        let adapter = Arc::new(FillingAdapter {
            calls: AtomicU64::new(0),
        });
        let file_len = 8 * 1024 * 1024; // 8 MiB > budget，但 < 绝对上限
        let source =
            AdapterByteSource::with_budget(adapter.clone(), "/big.mobi".into(), file_len, budget);
        let mut whole = vec![0u8; file_len as usize];
        let read = source
            .read_at(0, &mut whole)
            .expect("故意整本读不得被字节预算拒绝");
        assert_eq!(read as u64, file_len, "整本读必须一次拿到全部字节");
        assert_eq!(whole[0], 7);
        assert_eq!(whole[whole.len() - 1], 7);
        assert_eq!(
            adapter.calls.load(Ordering::SeqCst),
            1,
            "整本读应是一次远端读"
        );

        // 绝对上限之外：不算"故意整本读" ⇒ 字节预算照旧生效（避免"取消拒绝"变成无上限）。
        let oversized = COVER_WHOLE_FILE_MAX_BYTES + 1;
        assert!(
            !is_deliberate_whole_file(0, oversized as usize, oversized),
            "超过绝对上限的整本读不得豁免字节预算"
        );
        // 边界：恰好等于上限要豁免，超过一字节就不豁免。
        assert!(is_deliberate_whole_file(
            0,
            COVER_WHOLE_FILE_MAX_BYTES as usize,
            COVER_WHOLE_FILE_MAX_BYTES
        ));
        // 非整本读（只要一部分）永不豁免 —— 这条正是"病态扫描"的形态。
        assert!(!is_deliberate_whole_file(0, 16 * 1024, 512 * 1024 * 1024));
        assert!(!is_deliberate_whole_file(
            1024,
            8 * 1024 * 1024,
            8 * 1024 * 1024
        ));
    }

    /// 超过硬上限的单图必须"不读一个字节"就给具体原因，绝不整包下载。
    #[test]
    fn oversized_single_image_is_rejected_with_a_specific_reason_without_reading() {
        struct PanickingReader;
        impl RemoteProviderAdapter for PanickingReader {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(&self, _: &str, _: u64, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("超过硬上限的封面不得发出任何读取请求")
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("safe cover worker must never fall back to a whole-book read")
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<RemoteCapabilities, RemoteScanError> {
                Ok(RemoteCapabilities {
                    range_read: true,
                    pagination: false,
                })
            }
        }

        let oversized = COVER_FETCH_LIMIT_BYTES + 1;
        // `DecodedImage` 不实现 `Debug`（也不该为了测试去改共享解码类型），
        // 因此这里显式匹配而不是 `unwrap_err()`。
        let outcome = fetch_remote_cover_image_with_dimensions(
            Arc::new(PanickingReader),
            "/opaque-image",
            "huge.jpg",
            Some(oversized),
            "fp",
            RemoteAssetKind::ImageFile,
            Some(("/opaque-image".into(), Some(oversized), "fp".into())),
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            0,
            None,
            CoverFetchTrace {
                source_id: "cover-contract-source",
                asset_id: "/opaque-image",
            },
        );
        let error = match outcome {
            Ok(_) => panic!("超过硬上限的封面必须被具体原因拒绝"),
            Err(error) => error,
        };
        assert_eq!(error_code(&error), COVER_REASON_BYTES_LIMIT);
    }

    /// 第一档窗口被截断时必须放大窗口重试，并且只续读增量（不从头重读一遍）。
    #[test]
    fn truncated_window_escalates_once_and_reuses_the_prefix() {
        struct WindowedPng {
            bytes: Vec<u8>,
            requests: Mutex<Vec<(u64, u64)>>,
        }
        impl RemoteProviderAdapter for WindowedPng {
            fn list(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<
                (Vec<crate::remote_scan::model::RemoteEntry>, Option<String>),
                RemoteScanError,
            > {
                Err(RemoteScanError::Unsupported)
            }
            fn read_range(
                &self,
                _: &str,
                offset: u64,
                length: u64,
            ) -> Result<Vec<u8>, RemoteScanError> {
                self.requests.lock().unwrap().push((offset, length));
                let start = (offset as usize).min(self.bytes.len());
                let end = start.saturating_add(length as usize).min(self.bytes.len());
                Ok(self.bytes[start..end].to_vec())
            }
            fn read_file_limited(&self, _: &str, _: u64) -> Result<Vec<u8>, RemoteScanError> {
                panic!("windowed cover fetch must never fall back to a whole-file read")
            }
            fn normalize_path(&self, path: &str) -> String {
                normalize_path(path)
            }
            fn capabilities(
                &self,
                _: &str,
                _: &str,
            ) -> Result<RemoteCapabilities, RemoteScanError> {
                Ok(RemoteCapabilities {
                    range_read: true,
                    pagination: false,
                })
            }
        }

        let image = image::RgbaImage::from_fn(400, 800, |x, y| {
            image::Rgba([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255])
        });
        let mut encoded = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let full = encoded.into_inner();
        let first_window = 512_u64;
        assert!(
            full.len() as u64 > first_window + 1024,
            "fixture must be large enough for the first window to truncate it"
        );

        let adapter = WindowedPng {
            bytes: full.clone(),
            requests: Mutex::new(Vec::new()),
        };
        let decoded = fetch_cover_by_windows(
            &adapter,
            "/opaque-image",
            full.len() as u64,
            &[first_window, full.len() as u64],
            REMOTE_COVER_WIDTH,
            REMOTE_COVER_HEIGHT,
            None,
            CoverFetchTrace {
                source_id: "cover-contract-source",
                asset_id: "/opaque-image",
            },
        )
        .unwrap();
        assert_eq!((decoded.width, decoded.height), (340, 480));

        let requests = adapter.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "must escalate exactly once");
        assert_eq!(requests[0], (0, first_window));
        assert_eq!(
            requests[1],
            (first_window, full.len() as u64 - first_window),
            "escalation must continue from the prefix instead of re-reading the file"
        );
    }

    /// 长条封面必须来自**顶部**而不是中间：用"顶部红色标记 + 下方向灰度渐变"的
    /// 合成长图走真实解码路径，断言封面首行是顶部标记、末行不是。
    /// 设置 `RCH_STEP31_PROOF=<path>` 时同时写出封面 PNG 供人工复核。
    #[test]
    fn long_strip_cover_is_rendered_from_the_top_band() {
        let (width, height) = (400_u32, 4_000_u32);
        let marker_rows = height / 10;
        let image = image::RgbaImage::from_fn(width, height, |_x, y| {
            if y < marker_rows {
                image::Rgba([220, 30, 30, 255])
            } else {
                let level = (y * 255 / height) as u8;
                image::Rgba([level, level, level, 255])
            }
        });
        let mut encoded = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let bytes = encoded.into_inner();

        let cover =
            decode_cover_bounded(&bytes, REMOTE_COVER_WIDTH, REMOTE_COVER_HEIGHT, None, false)
                .unwrap();
        assert_eq!((cover.width, cover.height), (340, 480));

        let pixel = |x: u32, y: u32| -> (u8, u8, u8) {
            let offset = ((y * cover.width + x) * 4) as usize;
            (
                cover.rgba[offset],
                cover.rgba[offset + 1],
                cover.rgba[offset + 2],
            )
        };
        let (top_r, top_g, _) = pixel(0, 0);
        assert!(
            top_r > 150 && top_g < 100,
            "封面首行必须是长图顶部的标记，实际 ({top_r},{top_g})"
        );
        let (bottom_r, bottom_g, _) = pixel(0, cover.height - 1);
        assert!(!(bottom_r > 150 && bottom_g < 100), "封面不得取自长图中间");

        if let Ok(path) = std::env::var("RCH_STEP31_PROOF") {
            let mut out = io::Cursor::new(Vec::new());
            let rendered =
                image::RgbaImage::from_raw(cover.width, cover.height, cover.rgba.clone())
                    .expect("rgba buffer must match the cover dimensions");
            image::DynamicImage::ImageRgba8(rendered)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            std::fs::write(&path, out.into_inner()).unwrap();
        }
    }
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    use crate::remote_scan::cover_model::{CoverJobKey, CoverJobState};
    use crate::remote_scan::cover_state::CoverJobUpsertCause;
    use crate::remote_scan::cover_store;
    use rusqlite::params;

    /// 每个用例使用独立 source id：全局 DB 与 worker registry 都是进程级的。
    /// 需要 `--test-threads=1`（项目全量门禁即如此运行）。
    fn prepare(source_id: &str, session_token: i64) {
        // T8：观测**实际传进来的字符串**，失败点精确到这一行，而不是「下一次进入」。
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        let _ = crate::remote_scan::persistence::migrate(&conn);
        let _ = cover_store::migrate(&conn);
        conn.execute(
            "DELETE FROM remote_cover_job WHERE source_id=?1",
            [source_id],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM remote_scan_epoch WHERE source_id=?1",
            [source_id],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO book_sources(id,type,name) VALUES(?1,'115','wake-test')",
            [source_id],
        )
        .unwrap();
        bind_source_epoch(&conn, source_id, session_token);
    }

    fn bind_source_epoch(conn: &rusqlite::Connection, source_id: &str, token: i64) {
        conn.execute(
            "INSERT OR REPLACE INTO remote_scan_epoch(
                 source_id,generation,source_fingerprint,root_path,session_epoch,session_token)
             VALUES(?1,1,'fp','/','epoch-1',?2)",
            params![source_id, token],
        )
        .unwrap();
    }

    fn set_session_token(source_id: &str, token: i64) {
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        conn.execute(
            "UPDATE remote_scan_epoch SET session_token=?1 WHERE source_id=?2",
            params![token, source_id],
        )
        .unwrap();
    }

    fn key(source_id: &str, asset_id: &str) -> CoverJobKey {
        CoverJobKey {
            source_id: source_id.into(),
            asset_id: asset_id.into(),
            content_revision: "v1".into(),
            selection_revision: "default".into(),
            profile: "170x240@1".into(),
        }
    }

    fn seed_pending(source_id: &str, asset_id: &str) {
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        cover_store::upsert_job_on(
            &conn,
            &key(source_id, asset_id),
            CoverJobState::Pending,
            "background",
            10,
            1,
            "epoch-1",
            db::now_ms(),
            CoverJobUpsertCause::Demand,
        )
        .unwrap();
    }

    /// 造一个**未来的** retry_wait 期限：worker 会为它保持存活（睡眠切片 <= 30s），
    /// 这给出一个确定的"worker 正在运行"窗口，而无需长 sleep。
    fn seed_future_retry_wait(source_id: &str, asset_id: &str, in_ms: i64) {
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        let job = key(source_id, asset_id);
        cover_store::upsert_job_on(
            &conn,
            &job,
            CoverJobState::RetryWait,
            "background",
            10,
            1,
            "epoch-1",
            db::now_ms(),
            CoverJobUpsertCause::Demand,
        )
        .unwrap();
        conn.execute(
            "UPDATE remote_cover_job SET next_attempt_at=?1 WHERE job_key=?2",
            params![db::now_ms() + in_ms, job.encode()],
        )
        .unwrap();
    }

    fn job_row(source_id: &str, asset_id: &str) -> Option<(String, i64, Option<String>)> {
        let conn = db::get().lock().unwrap();
        conn.query_row(
            "SELECT state,attempt,error_code FROM remote_cover_job WHERE job_key=?1",
            [key(source_id, asset_id).encode()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok()
    }

    fn is_pending(source_id: &str, asset_id: &str) -> bool {
        job_row(source_id, asset_id).map(|(state, _, _)| state == "pending") == Some(true)
    }

    fn keys_for(source_id: &str) -> usize {
        let prefix = format!("{source_id}:");
        cover_workers()
            .lock()
            .unwrap()
            .workers
            .keys()
            .filter(|existing| existing.starts_with(&prefix))
            .count()
    }

    fn wait_until<F: Fn() -> bool>(predicate: F, timeout_ms: u64) -> bool {
        let started = std::time::Instant::now();
        loop {
            if predicate() {
                return true;
            }
            if started.elapsed().as_millis() >= u128::from(timeout_ms) {
                return predicate();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A：worker 正在运行（被未来 retry 期限留住）+ 新的 pending
    /// -> 唤醒正常、worker 槽位有界、每个 job 恰好被 claim 一次。
    #[test]
    fn source_wake_drains_pending_without_duplicating_the_worker() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("wake-a");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-a");
        prepare(&source, 42);
        // 未来 retry 期限必须先就位：它让 worker 消费完 pending 后仍保持存活，
        // 从而给出一个确定的"worker 正在运行"窗口（否则 worker 会立刻退出）。
        seed_future_retry_wait(&source, "asset-hold", 1_200);
        seed_pending(&source, "asset-1");
        wake_cover_worker_for_source(&source);

        assert!(
            wait_until(|| !is_pending(&source, "asset-1"), 3_000),
            "the source wake must start a consumer that drains the pending job"
        );
        assert!(
            wait_until(|| keys_for(&source) == 1, 1_000),
            "worker must stay alive for the future retry deadline"
        );

        seed_pending(&source, "asset-2");
        wake_cover_worker_for_source(&source);
        assert!(
            keys_for(&source) <= COVER_WORKERS_PER_SOURCE,
            "worker slots must stay bounded by the per-source concurrency limit"
        );

        assert!(
            wait_until(|| !is_pending(&source, "asset-2"), 3_000),
            "the already-running worker must pick up the new pending job"
        );
        assert_eq!(
            job_row(&source, "asset-2").unwrap().1,
            1,
            "a job must be claimed exactly once"
        );

        // 收尾（全部断言之后）：等本用例的 worker 退出，免得它的写入跨到下一用例。
        assert!(
            wait_until(|| keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// B：worker 已退出之后，新的 pending + 可用 session -> 通过 source-level wake 重新启动。
    #[test]
    fn exited_worker_is_restarted_by_a_source_wake() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("wake-b");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-b");
        prepare(&source, 42);
        seed_pending(&source, "asset-1");
        wake_cover_worker_for_source(&source);
        assert!(wait_until(|| !is_pending(&source, "asset-1"), 3_000));
        assert!(
            wait_until(|| keys_for(&source) == 0, 2_000),
            "a drained worker must exit and release its single-flight key"
        );

        seed_pending(&source, "asset-2");
        wake_cover_worker_for_source(&source);
        assert!(
            wait_until(|| !is_pending(&source, "asset-2"), 3_000),
            "a restarted worker must consume the new pending job"
        );
        assert!(
            wait_until(|| keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// C：没有可用 session 时 -- 不消费、pending 不丢、不启动任何 worker
    /// （因此没有任何网络 I/O）；session attach 后再唤醒即可被处理。
    #[test]
    fn pending_without_a_session_survives_until_a_session_is_attached() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("wake-c");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-c");
        prepare(&source, 0);
        seed_pending(&source, "asset-1");

        wake_cover_worker_for_source(&source);
        std::thread::sleep(std::time::Duration::from_millis(150));

        assert_eq!(
            keys_for(&source),
            0,
            "without a session the coordinator must not spawn a worker"
        );
        assert!(
            is_pending(&source, "asset-1"),
            "pending work must stay durable when no session is available"
        );
        assert_eq!(
            job_row(&source, "asset-1").unwrap().1,
            0,
            "must not be claimed"
        );

        set_session_token(&source, 42);
        wake_cover_worker_for_source(&source);
        assert!(
            wait_until(|| !is_pending(&source, "asset-1"), 3_000),
            "after the session is attached the durable pending job must be consumed"
        );
        assert!(
            wait_until(|| keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// D：连续多次 source wake -- single-flight 仍成立，只被消费一次。
    #[test]
    fn repeated_source_wakes_do_not_duplicate_consumption() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("wake-d");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-d");
        prepare(&source, 42);
        seed_pending(&source, "asset-1");
        for _ in 0..5 {
            wake_cover_worker_for_source(&source);
            assert!(
                keys_for(&source) <= COVER_WORKERS_PER_SOURCE,
                "worker slots must stay bounded by the per-source concurrency limit"
            );
        }
        assert!(wait_until(|| !is_pending(&source, "asset-1"), 3_000));
        assert_eq!(
            job_row(&source, "asset-1").unwrap().1,
            1,
            "five wakes must still produce exactly one claim"
        );
        assert!(
            wait_until(|| keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// worker 退出预算（毫秒）。引自常量，不写字面量。
    fn worker_exit_budget_ms() -> u64 {
        crate::test_globals::WORKER_EXIT_BUDGET.as_millis() as u64
    }
}

#[cfg(test)]
mod session_ready_tests {
    use super::*;
    use crate::remote_scan::cover_model::{CoverJobKey, CoverJobState};
    use crate::remote_scan::cover_state::CoverJobUpsertCause;
    use crate::remote_scan::cover_store::{self, LONG_RETRY_DELAY_MS};
    use rusqlite::params;

    const SESSION: u64 = 77;

    fn key(source_id: &str, asset_id: &str) -> CoverJobKey {
        CoverJobKey {
            source_id: source_id.into(),
            asset_id: asset_id.into(),
            content_revision: "v1".into(),
            selection_revision: cover_store::DEFAULT_SELECTION_REVISION.into(),
            profile: "170x240@1".into(),
        }
    }

    /// 建 source + 一个已绑定的 epoch，并放一条 overdue、未消耗的 retryable 终态失败。
    fn prepare_overdue_failure(source_id: &str, generation: i64, session_epoch: &str) {
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        let _ = crate::remote_scan::persistence::migrate(&conn);
        let _ = cover_store::migrate(&conn);
        conn.execute(
            "DELETE FROM remote_cover_job WHERE source_id=?1",
            [source_id],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM remote_scan_epoch WHERE source_id=?1",
            [source_id],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO book_sources(id,type,name) VALUES(?1,'115','ready-test')",
            [source_id],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO remote_scan_epoch(
                 source_id,generation,source_fingerprint,root_path,session_epoch,session_token)
             VALUES(?1,?2,'fp','/',?3,?4)",
            params![
                source_id,
                generation,
                session_epoch,
                i64::try_from(SESSION).unwrap()
            ],
        )
        .unwrap();
        let job = key(source_id, "asset");
        cover_store::upsert_job_on(
            &conn,
            &job,
            CoverJobState::Failed,
            "background",
            10,
            generation,
            session_epoch,
            0,
            CoverJobUpsertCause::Demand,
        )
        .unwrap();
        // 一个已经过期、尚未消耗的 failure episode。
        conn.execute(
            "UPDATE remote_cover_job
                SET long_retry_not_before=?1,long_retry_consumed=0,long_retry_pending=0
              WHERE job_key=?2",
            params![db::now_ms() - LONG_RETRY_DELAY_MS, job.encode()],
        )
        .unwrap();
    }

    fn job_row(source_id: &str, asset_id: &str) -> Option<(String, i64, i64, i64, Option<i64>)> {
        let conn = db::get().lock().unwrap();
        conn.query_row(
            "SELECT state,attempt,long_retry_consumed,long_retry_pending,long_retry_not_before
               FROM remote_cover_job WHERE job_key=?1",
            [key(source_id, asset_id).encode()],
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
        .ok()
    }

    fn wait_until<F: Fn() -> bool>(predicate: F, timeout_ms: u64) -> bool {
        let started = std::time::Instant::now();
        loop {
            if predicate() {
                return true;
            }
            if started.elapsed().as_millis() >= u128::from(timeout_ms) {
                return predicate();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn notify(source_id: &str) -> RemoteCoverReconcileDto {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("tokio runtime");
        runtime
            .block_on(notify_source_session_ready(source_id.to_string(), SESSION))
            .expect("lifecycle notification must not fail")
    }

    /// 给该 source 补一个 library 缺口（用于验证补齐器经 lifecycle 事件生效）。
    fn seed_gap(source_id: &str, path: &str) {
        crate::test_globals::assert_namespaced_id("source_id", source_id);
        let conn = db::get().lock().unwrap();
        let asset_id = crate::db::library_index_id("fp", path);
        conn.execute(
            "INSERT OR REPLACE INTO library_index(
                 id,source_id,name,path,entry_type,asset_kind,content_fingerprint,
                 listing_complete,deleted,updated_at)
             VALUES(?1,?2,'book.cbz',?3,'file','ArchiveFile','fp',1,0,1)",
            params![asset_id, source_id, path],
        )
        .unwrap();
    }

    /// L1：新有效 session 建立 → overdue retryable failed 被推进 → worker 可消费。
    #[test]
    fn l1_session_creation_promotes_overdue_compensation_and_wakes_a_consumer() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("ready-l1");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-l1");
        prepare_overdue_failure(&source, 3, "epoch-l1");

        let report = notify(&source);
        assert!(
            report.binding_available,
            "the session binding must be recognized"
        );
        assert_eq!(report.compensation_promoted, 1);
        assert!(report.claimable, "promotion must report claimable work");

        // worker 必须真的把它领走（该源没有 route，因此是零网络的 route-missing 分支）。
        assert!(
            wait_until(
                || job_row(&source, "asset").map(|r| r.0 != "pending") == Some(true),
                3_000
            ),
            "the lifecycle event must leave a live consumer behind"
        );
        let (_, attempt, consumed, pending, _) = job_row(&source, "asset").unwrap();
        assert_eq!(attempt, 1, "claimed exactly once");
        assert_eq!(
            consumed, 1,
            "the claim is what consumes the compensation budget"
        );
        assert_eq!(
            pending, 0,
            "the compensation-pending marker must be cleared"
        );
        assert!(
            wait_until(|| worker_keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// L2：只是重复读取同一个已有 session（或重复通知）→ 不重复 job / 不重复 claim / 不多 consumer。
    #[test]
    fn l2_repeated_identical_notifications_do_not_duplicate_anything() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("ready-l2");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-l2");
        prepare_overdue_failure(&source, 3, "epoch-l2");
        seed_gap(&source, "/l2-book.cbz");

        let first = notify(&source);
        assert_eq!(first.compensation_promoted, 1);
        assert_eq!(first.jobs_created, 1);
        assert!(wait_until(
            || job_row(&source, "asset").map(|r| r.0 != "pending") == Some(true),
            3_000
        ));

        // 连续重复通知：不得重复生成 job、不得重复消耗、不得多起 consumer。
        for _ in 0..4 {
            let again = notify(&source);
            assert_eq!(
                again.compensation_promoted, 0,
                "an open episode must not re-promote"
            );
            assert_eq!(again.jobs_created, 0, "no duplicate job may be created");
        }
        let count: i64 = db::get()
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM remote_cover_job WHERE source_id=?1",
                [&source],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 2,
            "one promoted job + one replenished gap, never more"
        );
        assert_eq!(
            job_row(&source, "asset").map(|r| r.1),
            Some(1),
            "no extra claim may happen"
        );
        assert!(
            wait_until(|| worker_keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// L3：session renewal —— 已完成的 generation 能绑定到当前有效 session，且补偿可恢复。
    #[test]
    fn l3_a_renewed_session_rebinds_a_completed_generation_and_recovers_compensation() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("ready-l3");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-l3");
        // 关键差异：epoch 里**没有**当前 session 的绑定（session_token=0，代表旧会话已失效）。
        {
            let conn = db::get().lock().unwrap();
            let _ = crate::remote_scan::persistence::migrate(&conn);
            let _ = cover_store::migrate(&conn);
            conn.execute("DELETE FROM remote_cover_job WHERE source_id=?1", [&source])
                .unwrap();
            conn.execute(
                "DELETE FROM remote_scan_epoch WHERE source_id=?1",
                [&source],
            )
            .unwrap();
            conn.execute(
                "DELETE FROM remote_scan_state WHERE source_id=?1",
                [&source],
            )
            .unwrap();
            // 重绑的前置条件：book_sources 的身份必须与 epoch 的身份一致。
            conn.execute(
                "INSERT OR REPLACE INTO book_sources(id,type,name,fingerprint,path)
                 VALUES(?1,'115','ready-test','fp','/')",
                [&source],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO remote_scan_epoch(
                     source_id,generation,source_fingerprint,root_path,session_epoch,session_token)
                 VALUES(?1,4,'fp','/','epoch-old',0)",
                [&source],
            )
            .unwrap();
            // 该 generation 已经成功完成 —— 只有 Succeeded 代际允许被新 session 重绑。
            conn.execute(
                "INSERT OR REPLACE INTO remote_scan_state(source_id,status,mode,generation)
                 VALUES(?1,'Succeeded','Snapshot',4)",
                [&source],
            )
            .unwrap();
        }
        // 载入一条 overdue 的 failed（挂在旧 epoch 上）。
        {
            let conn = db::get().lock().unwrap();
            let job = key(&source, "asset");
            cover_store::upsert_job_on(
                &conn,
                &job,
                CoverJobState::Failed,
                "background",
                10,
                4,
                "epoch-old",
                0,
                CoverJobUpsertCause::Demand,
            )
            .unwrap();
            conn.execute(
                "UPDATE remote_cover_job
                    SET long_retry_not_before=?1,long_retry_consumed=0,long_retry_pending=0
                  WHERE job_key=?2",
                params![db::now_ms() - LONG_RETRY_DELAY_MS, job.encode()],
            )
            .unwrap();
        }

        // 续期/新会话就绪：必须重绑并恢复补偿。
        let report = notify(&source);
        assert!(
            report.binding_available,
            "a completed generation must be rebindable to the renewed session"
        );
        assert_eq!(report.compensation_promoted, 1);
        assert!(wait_until(
            || job_row(&source, "asset").map(|r| r.0 != "pending") == Some(true),
            3_000
        ));
        assert_eq!(job_row(&source, "asset").map(|r| r.2), Some(1));
        assert!(
            wait_until(|| worker_keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// L4：相邻/重复事件下长期补偿最多消费一次，且不会把已消耗的 failed 重新变 pending、
    ///     也不会多 spawn worker。
    #[test]
    fn l4_adjacent_events_consume_the_long_retry_budget_at_most_once() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("ready-l4");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-l4");
        prepare_overdue_failure(&source, 3, "epoch-l4");

        // 第一次通知：推进 + 消费。
        let first = notify(&source);
        assert_eq!(first.compensation_promoted, 1);
        assert!(wait_until(
            || job_row(&source, "asset").map(|r| r.0 != "pending") == Some(true),
            3_000
        ));
        let (_, attempt, consumed, _, not_before) = job_row(&source, "asset").unwrap();
        assert_eq!(attempt, 1);
        assert_eq!(consumed, 1);
        assert!(not_before.is_some(), "the exhausted episode stays recorded");

        // 之后无论来多少次事件：都不得再自动补偿这一条。
        for _ in 0..3 {
            let again = notify(&source);
            assert_eq!(again.compensation_promoted, 0);
        }
        assert_eq!(
            job_row(&source, "asset").map(|r| r.1),
            Some(1),
            "still exactly one claim"
        );

        // 且 worker 槽位数有界（不得超过每源并发上限）。
        assert!(
            worker_keys_for(&source) <= super::COVER_WORKERS_PER_SOURCE,
            "worker slots must stay bounded"
        );
        assert!(
            wait_until(|| worker_keys_for(&source) == 0, worker_exit_budget_ms()),
            "本用例的 worker 未在预算内退出"
        );
    }

    /// 本用例 source 对应的 worker 键数（按 source_id 前缀过滤）。
    fn worker_keys_for(source_id: &str) -> usize {
        let prefix = format!("{source_id}:");
        cover_workers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workers
            .keys()
            .filter(|existing| existing.starts_with(&prefix))
            .count()
    }

    /// worker 退出预算（毫秒）。引自常量，不写字面量。
    fn worker_exit_budget_ms() -> u64 {
        crate::test_globals::WORKER_EXIT_BUDGET.as_millis() as u64
    }
}

#[cfg(test)]
mod rg_a_cover_failure_decision_tests {
    //! RG-A / A-3：退避**决策数学**契约（纯函数，不涉及 worker orchestration）。
    use super::*;
    use crate::remote_scan::cover_model::CoverJobState;

    fn decision(error: &RemoteScanError, attempt: i64) -> super::CoverFailureDecision {
        super::cover_job_failure_decision(error, attempt)
    }

    #[test]
    fn rg_a_decision_rate_limited_prefers_server_retry_after() {
        let d = decision(
            &RemoteScanError::RateLimited {
                retry_after_ms: Some(7_000),
            },
            2,
        );
        assert_eq!(d.state, CoverJobState::RetryWait);
        assert_eq!(
            d.retry_after_ms,
            Some(7_000),
            "server value must win over 4s"
        );
    }

    #[test]
    fn rg_a_decision_rate_limited_without_retry_after_uses_exponential() {
        for (attempt, expected_ms) in [(0_i64, 1_000_u64), (1, 2_000), (2, 4_000)] {
            let d = decision(
                &RemoteScanError::RateLimited {
                    retry_after_ms: None,
                },
                attempt,
            );
            assert_eq!(d.state, CoverJobState::RetryWait);
            assert_eq!(d.retry_after_ms, Some(expected_ms), "attempt {attempt}");
        }
    }

    #[test]
    fn rg_a_decision_transient_uses_the_same_bounded_exponential() {
        let d = decision(&RemoteScanError::TransientNetwork("x".into()), 1);
        assert_eq!(d.state, CoverJobState::RetryWait);
        assert_eq!(d.retry_after_ms, Some(2_000));
        let r = decision(
            &RemoteScanError::RateLimited {
                retry_after_ms: None,
            },
            1,
        );
        assert_eq!(d.retry_after_ms, r.retry_after_ms);
    }

    #[test]
    fn rg_a_decision_non_retryable_never_enters_retry_bucket() {
        let forbidden = decision(&RemoteScanError::Forbidden, 0);
        assert_eq!(forbidden.state, CoverJobState::Blocked);
        assert_eq!(forbidden.retry_after_ms, None);

        let unauthorized = decision(&RemoteScanError::Unauthorized, 0);
        assert_eq!(unauthorized.state, CoverJobState::Blocked);
        assert_eq!(unauthorized.retry_after_ms, None);

        let method_not_allowed = decision(
            &RemoteScanError::HttpStatus {
                stage: "range_probe".into(),
                status: 405,
            },
            0,
        );
        assert_eq!(method_not_allowed.state, CoverJobState::Failed);
        assert_eq!(method_not_allowed.retry_after_ms, None);

        for state in [
            forbidden.state,
            unauthorized.state,
            method_not_allowed.state,
        ] {
            assert_ne!(state, CoverJobState::RetryWait);
        }
    }

    /// 边界 5：退避上界。
    ///
    /// **RG-A 实测发现**：在 `attempt < 3` 的既有阈值下，**可达**延迟只有 1s / 2s / 4s；
    /// 表达式中的 `clamp(0, 10)`（cap = 2^10 s）是**防御性上界**，当前阈值下**不可达**
    /// —— 除非未来放宽 attempt 阈值（RG-A **不**修改它）。
    ///
    /// 因此本用例钉住两件真实事实：
    /// 1. 可达延迟始终落在防御性上界之内；
    /// 2. `attempt >= 3` 一律终态（无延迟），cap 根本不会被触及。
    #[test]
    fn rg_a_decision_reachable_delays_stay_within_the_defensive_cap() {
        for attempt in [0_i64, 1, 2] {
            let d = decision(&RemoteScanError::TransientNetwork("x".into()), attempt);
            let delay = d
                .retry_after_ms
                .expect("reachable attempts must carry a delay");
            assert!(
                delay <= 1024 * 1_000,
                "delay {delay} must stay within the defensive cap"
            );
        }
        for attempt in [3_i64, 10, 11, 64] {
            let d = decision(&RemoteScanError::TransientNetwork("x".into()), attempt);
            assert_eq!(
                d.retry_after_ms, None,
                "attempt {attempt} must be terminal (cap must not be reachable)"
            );
            assert_eq!(d.state, CoverJobState::Failed);
        }
    }

    #[test]
    fn rg_a_decision_attempt_three_is_terminal_and_unchanged() {
        let transient = decision(&RemoteScanError::TransientNetwork("x".into()), 3);
        assert_eq!(transient.state, CoverJobState::Failed);
        assert_eq!(transient.retry_after_ms, None);

        let limited = decision(
            &RemoteScanError::RateLimited {
                retry_after_ms: Some(9_000),
            },
            3,
        );
        assert_eq!(
            limited.state,
            CoverJobState::Failed,
            "even a server Retry-After must not extend the short budget"
        );
        assert_eq!(limited.retry_after_ms, None);
    }

    #[test]
    fn rg_a_decision_other_categories_map_as_before() {
        assert_eq!(
            decision(&RemoteScanError::RangeUnavailable, 0).state,
            CoverJobState::Unsupported
        );
        assert_eq!(
            decision(&RemoteScanError::Unsupported, 0).state,
            CoverJobState::Unsupported
        );
        assert_eq!(
            decision(&RemoteScanError::Cancelled, 0).state,
            CoverJobState::Cancelled
        );
    }

    #[test]
    fn rg_a_decision_is_pure_and_deterministic() {
        let error = RemoteScanError::RateLimited {
            retry_after_ms: None,
        };
        let a = decision(&error, 2);
        let b = decision(&error, 2);
        assert_eq!(a.state, b.state);
        assert_eq!(a.error_code, b.error_code);
        assert_eq!(a.retry_after_ms, b.retry_after_ms);
        let negative = decision(&error, -5);
        assert_eq!(negative.retry_after_ms, Some(1_000));
    }
}

/// RG-B ①：把提供商错误**归类为安全子原因**并持久化（只写枚举，**绝不**透传提供商原文，
/// 避免 URL/凭据/私有路径进入数据库与 UI）。
///
/// 背景：此前所有提供商失败都只记为笼统的 `provider`，导致"251 个失败到底是什么"无法归因
/// （见真实库：夸克 attempt 1 即有 251 个 provider 失败，首试即败且与成功同分钟 ⇒ 与资产相关）。
#[flutter_rust_bridge::frb(ignore)]
fn provider_failure_code(message: &str) -> &'static str {
    let text = message.to_ascii_lowercase();
    if text.contains("404") || text.contains("not found") || text.contains("不存在") {
        return "provider:notFound";
    }
    if text.contains("403") || text.contains("forbidden") || text.contains("denied") {
        return "provider:forbidden";
    }
    if text.contains("401") || text.contains("unauthor") || text.contains("登录") {
        return "provider:unauthorized";
    }
    if text.contains("429") || text.contains("rate") || text.contains("频繁") {
        return "provider:rateLimited";
    }
    if text.contains("timeout") || text.contains("timed out") || text.contains("超时") {
        return "provider:timeout";
    }
    if text.contains("decode") || text.contains("解码") || text.contains("invalid image") {
        return "provider:decodeFailed";
    }
    if text.contains("cover") || text.contains("封面") {
        return "provider:noCover";
    }
    "provider:other"
}

#[cfg(test)]
mod provider_failure_code_tests {
    use super::provider_failure_code;

    /// 分类必须安全（固定枚举）且**绝不泄露**提供商原文。
    #[test]
    fn classifies_safely_and_never_leaks_provider_text() {
        assert_eq!(
            provider_failure_code("HTTP 404 Not Found"),
            "provider:notFound"
        );
        assert_eq!(provider_failure_code("403 Forbidden"), "provider:forbidden");
        assert_eq!(
            provider_failure_code("429 too many requests"),
            "provider:rateLimited"
        );
        assert_eq!(
            provider_failure_code("request timed out"),
            "provider:timeout"
        );
        assert_eq!(
            provider_failure_code("image decode failed"),
            "provider:decodeFailed"
        );
        assert_eq!(provider_failure_code("封面缺失"), "provider:noCover");
        // 含敏感信息的未知错误 ⇒ 只留枚举，不透传。
        assert_eq!(
            provider_failure_code("https://secret.example/x?token=abc failed"),
            "provider:other"
        );
    }
}

#[cfg(test)]
mod p2_stop_contract_tests {
    use super::*;

    fn p2_status(source: &str) -> RemoteScanStatusDto {
        RemoteScanStatusDto {
            source_id: source.into(), status: "running".into(), mode: "full".into(), generation: 1,
            checkpoint: None, last_success_at: None, error_code: None, processed: 0, total: 0,
            listing_phase: "pending".into(), directories_checked: 0, discovered_books: 0, discovery_complete: false,
            ready_books: 0, active_books: 0, pending_books: 0, retry_books: 0, blocked_books: 0,
            unsupported_books: 0, failed_books: 0, available_books: 0, waiting_books: 0, other_books: 0,
            view_revision: 0, source_state: String::new(), retry_not_before: None,
            failed_directories: 0, waiting_directories: 0,
        }
    }

    fn p2_job(source: &str, session: u64) -> Arc<ScanJob> {
        Arc::new(ScanJob {
            job_id: format!("{source}-job"),
            config: StartConfig {
                source_type: "webdav".into(), source_id: source.into(), session,
                root_path: "/".into(), mode: "full".into(), initial_listing_json: None, force_recheck: false,
            },
            status: Mutex::new(p2_status(source)),
            token: CancellationToken::new(),
            completion: Arc::new(ScanCompletion::default()),
            control: Mutex::new(()),
        })
    }

    fn seed_partial_scan(ns: &str, session: u64) -> (String, String) {
        let source = format!("{ns}-source");
        let conn = db::get().lock().unwrap();
        conn.execute(
            "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)",
            params![source, format!("{ns}-fp")],
        ).unwrap();
        let epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", session).unwrap();
        conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
        conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
        persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
        let entry = crate::remote_scan::model::RemoteEntry {
            name: "a.cbz".into(), logical_path: "/a.cbz".into(), provider_path: Some("fid-a".into()),
            is_dir: false, size: Some(3), mtime: None,
            asset_kind: crate::remote_scan::model::RemoteAssetKind::ArchiveFile,
        };
        persistence::commit_listing_page_fenced(
            &conn, &source, "/", &[entry], 1, &epoch, "pfp", Some("cursor-next"),
            &crate::remote_scan::model::RemoteAssetKind::ContainerDir,
            false, false, false, false, false, false,
        ).unwrap();
        let pending = ScanDirectoryTask::new(&source, "/later", 1)
            .with_session_epoch(epoch.clone()).with_cursor(Some("later-cursor".into()), 2);
        persistence::store_pending_task(&conn, &pending).unwrap();
        let cover = CoverTask {
            source_id: source.clone(), logical_path: "/a.cbz".into(), fingerprint: "rev-a".into(),
            profile: "default".into(), generation: 1, session_epoch: epoch.clone(), queue_order: 0,
        };
        persistence::stage_cover_task(&conn, 1, "webdav|source|/a.cbz", &cover).unwrap();
        let job_key = crate::remote_scan::cover_model::CoverJobKey {
            source_id: source.clone(),
            asset_id: crate::db::library_index_id(&format!("{ns}-fp"), "/a.cbz"),
            content_revision: "rev-a".into(),
            selection_revision: "default".into(),
            profile: "cancelled-job-fixture".into(),
        };
        crate::remote_scan::cover_store::upsert_job_on(
            &conn, &job_key,
            crate::remote_scan::cover_model::CoverJobState::Pending,
            "background", 0, 1, &epoch, crate::db::now_ms(),
            CoverJobUpsertCause::Demand,
        ).unwrap();
        (source, epoch)
    }

    #[test]
    fn cancel_stop_atomically_discards_uncommitted_generation_state() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-stop-cancel");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, _epoch) = seed_partial_scan(&ns, 7);
        let job = p2_job(&source, 7);
        persist_stop(&job, "cancelled").expect("cancel stop commits");
        let conn = db::get().lock().unwrap();
        let state: (String, String, String, String) = conn.query_row(
            "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1),
                    (SELECT error_code FROM remote_scan_state WHERE source_id=?1),
                    (SELECT state FROM remote_scan_run WHERE source_id=?1),
                    (SELECT status FROM remote_scan_config WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).unwrap();
        assert_eq!(state, ("Failed".into(), "cancelled".into(), "CANCELLED".into(), "cancelled".into()));
        let leftovers: (i64,i64,i64,i64,i64,i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_pending WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_cover_stage WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        ).unwrap();
        assert_eq!(leftovers, (0,0,0,0,0,0), "cancel must discard all uncommitted staging/preview/work");
        let cancelled_jobs: i64 = conn.query_row(
            "SELECT COUNT(*) FROM remote_cover_job WHERE source_id=?1 AND state='cancelled'",
            [&source], |r| r.get(0),
        ).unwrap();
        assert_eq!(cancelled_jobs, 1, "queued preview cover jobs of the cancelled generation are cancelled");
        drop(conn);
        // Already terminal: a stale/duplicate stop cannot mutate a newer state.
        assert!(persist_stop(&job, "cancelled").is_err());
    }

    #[test]
    fn swipe_completed_focus_does_not_replay_root() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("focus-complete");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, epoch) = seed_partial_scan(&ns, 9511);
        let conn = db::get().lock().unwrap();
        assert!(persistence::push_directory_front_on(&conn, &source, "/").unwrap());
        assert_eq!(persistence::pending_task_count(&conn, &source, 1).unwrap(), 2);
        persistence::commit_listing_page_fenced(
            &conn, &source, "/", &[], 1, &epoch, "end", None,
            &crate::remote_scan::model::RemoteAssetKind::ContainerDir,
            true, true, true, false, false, false,
        ).unwrap();
        assert_eq!(persistence::pending_task_count(&conn, &source, 1).unwrap(), 1);
        let later = persistence::take_pending_task(&conn, &source, 1).unwrap().unwrap();
        assert_eq!(later.cursor.as_deref(), Some("later-cursor"));
        let forced = ScanDirectoryTask::new(&source, "/forced", 1)
            .with_session_epoch(epoch.clone()).incremental().force_recheck();
        persistence::store_pending_task(&conn, &forced).unwrap();
        persistence::commit_listing_page_fenced(
            &conn, &source, "/forced", &[], 1, &epoch, "forced", None,
            &crate::remote_scan::model::RemoteAssetKind::ContainerDir,
            true, false, true, false, false, false,
        ).unwrap();
        let pending = persistence::take_pending_task(&conn, &source, 1).unwrap().unwrap();
        assert!(pending.force_recheck && pending.incremental);
    }

    #[test]
    fn swipe_local_metadata_gap_retries_but_remote_missing_stays_terminal() {
        use crate::remote_scan::cover_model::CoverJobState;
        for attempt in 1..=2 {
            let (state, _, delay) = cover_job_failure_state(&cover_metadata_failure(attempt), attempt);
            assert_eq!(state, CoverJobState::RetryWait);
            assert_eq!(delay, Some(1000 << attempt));
        }
        for (error, attempt) in [(cover_metadata_failure(3), 3), (RemoteScanError::NotFound, 1)] {
            let (state, code, delay) = cover_job_failure_state(&error, attempt);
            assert_eq!(state, CoverJobState::Failed);
            assert_eq!(code.as_deref(), Some("notFound"));
            assert_eq!(delay, None);
        }
    }

    #[test]
    fn swipe_hot_resume_after_reconnect_uses_current_session() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("swipe-resume-hot");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, _epoch) = seed_partial_scan(&ns, 9301);
        let job = p2_job(&source, 9301);
        persist_stop(&job, "paused").expect("pause commits");
        {
            let mut status = job.status.lock().unwrap();
            status.status = "paused".into();
            status.error_code = Some("paused".into());
        }
        *job.completion.state.lock().unwrap() = Some(true);
        jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
        // Reconnect in the same process: the old token is gone and the source
        // now owns a new live session.
        crate::api::source::register_test_webdav_session(9302);
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(notify_source_session_ready(source.clone(), 9302)).unwrap();
        assert_eq!(remote_scan_resume(source.clone()), Ok(()));
        {
            let conn = db::get().lock().unwrap();
            let (token, generation): (i64, i64) = conn.query_row(
                "SELECT session_token,generation FROM remote_scan_epoch WHERE source_id=?1 AND generation=1",
                [&source], |row| Ok((row.get(0)?, row.get(1)?)),
            ).unwrap();
            assert_eq!(token, 9302);
            assert_eq!(generation, 1);
        }
        if let Some(current) = jobs().lock().unwrap().remove(&source) {
            current.token.cancel();
            let deadline = Instant::now() + Duration::from_secs(5);
            while current.completion.state.lock().ok().and_then(|s| *s) != Some(true) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        crate::api::source::unregister_test_webdav_session(9302);
    }

    #[test]
    fn swipe_cold_resume_uses_current_source_session_not_persisted_token() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("swipe-resume-live");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        {
            let conn = db::get().lock().unwrap();
            conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)", params![&source, format!("{ns}-fp")]).unwrap();
            persistence::mark_full_scan_succeeded(&conn, &source, 0).unwrap();
            persistence::bind_scan_epoch(&conn, &source, 1, "/", 9102).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'paused','Incremental',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','incremental',1,'paused',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "PAUSED", Some("paused"), 0, false).unwrap();
        }
        crate::api::source::register_test_webdav_session(9103);
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(notify_source_session_ready(source.clone(), 9103)).unwrap();
        assert_eq!(remote_scan_resume(source.clone()), Ok(()));
        let conn = db::get().lock().unwrap();
        let (epoch, token): (String, i64) = conn.query_row("SELECT session_epoch,session_token FROM remote_scan_epoch WHERE source_id=?1 AND generation=1", [&source], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(token, 9103);
        assert!(!epoch.is_empty());
        drop(conn);
        if let Some(job) = jobs().lock().unwrap().remove(&source) {
            job.token.cancel();
            let deadline = Instant::now() + Duration::from_secs(5);
            while job.completion.state.lock().ok().and_then(|s| *s) != Some(true) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        crate::api::source::unregister_test_webdav_session(9103);
    }

    #[test]
    fn swipe_cold_resume_refuses_session_owned_by_another_source() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("swipe-resume-foreign");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        let other = format!("{ns}-other");
        {
            let conn = db::get().lock().unwrap();
            conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)", params![&source, format!("{ns}-fp")]).unwrap();
            persistence::mark_full_scan_succeeded(&conn, &source, 0).unwrap();
            persistence::bind_scan_epoch(&conn, &source, 1, "/", 9202).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'paused','Incremental',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','incremental',1,'paused',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "PAUSED", Some("paused"), 0, false).unwrap();
        }
        crate::api::source::register_test_webdav_session(9202);
        remember_live_source_session(&other, 9202);
        assert_eq!(remote_scan_resume(source.clone()), Err("remote session unavailable".into()));
        assert!(!jobs().lock().unwrap().contains_key(&source));
        let conn = db::get().lock().unwrap();
        let token: i64 = conn.query_row("SELECT session_token FROM remote_scan_epoch WHERE source_id=?1 AND generation=1", [&source], |r| r.get(0)).unwrap();
        assert_eq!(token, 9202);
        crate::api::source::unregister_test_webdav_session(9202);
    }

    #[test]
    fn swipe_retry_wait_respects_deadline_and_cancellation() {
        let token = CancellationToken::new();
        let deadline = db::now_ms() + 80;
        wait_until_or_nudge(&token, "swipe-test", deadline);
        assert!(db::now_ms() >= deadline);
        let worker = token.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            wait_until_or_nudge(&worker, "swipe-test", db::now_ms() + 60_000);
            tx.send(()).unwrap();
        });
        std::thread::sleep(Duration::from_millis(100));
        token.cancel();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn swipe_incremental_requires_matching_baseline_and_previous_mode() {
        let interrupted = Some("interrupted");
        let inc = Some("Incremental");
        assert!(recover_incremental("incremental", interrupted, inc, true, false));
        assert!(!recover_incremental("full", interrupted, inc, true, false));
        assert!(!recover_incremental("incremental", interrupted, inc, false, false));
        assert!(!recover_incremental("incremental", interrupted, Some("Snapshot"), true, false));
        for state in ["Failed", "Cancelled", "paused", "Running", "WaitingRetry"] {
            assert!(!recover_incremental("incremental", Some(state), inc, true, false));
        }
        assert!(recover_incremental("full", Some("paused"), inc, true, true));
    }

    #[test]
    fn swipe_incremental_preserves_cursor_across_twenty_session_changes() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("swipe-incremental");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, _) = seed_partial_scan(&ns, 7);
        {
            let conn = db::get().lock().unwrap();
            persistence::mark_full_scan_succeeded(&conn, &source, 0).unwrap();
            for sql in [
                "UPDATE remote_scan_state SET mode='Incremental' WHERE source_id=?1",
                "UPDATE remote_scan_config SET mode='incremental' WHERE source_id=?1",
                "UPDATE remote_scan_dir_progress SET incremental=1,force_recheck=1 WHERE source_id=?1",
                "UPDATE remote_scan_pending SET incremental=1,force_recheck=1 WHERE source_id=?1",
            ] {
                assert_eq!(conn.execute(sql, [&source]).unwrap(), 1);
            }
        }
        for session in 8..28 {
            {
                let conn = db::get().lock().unwrap();
                assert!(persistence::recover_interrupted_scan(&conn, &source).unwrap());
            }
            let status = remote_scan_status(source.clone()).unwrap();
            assert_eq!(status.status, "interrupted");
            assert_eq!(status.mode, "incremental");
            assert_eq!(status.generation, 1);
            let conn = db::get().lock().unwrap();
            assert!(persistence::has_full_scan_baseline(&conn, &source).unwrap());
            let epoch = persistence::advance_logical_scan_on(&conn, &source, 1, "/", session).unwrap().unwrap();
            persistence::rebind_resumed_epoch_on(&conn, &source, 1, &epoch).unwrap();
            let tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch, "/", &status.mode, false).unwrap();
            let root = tasks.iter().find(|t| t.logical_path == "/").unwrap();
            assert!(root.incremental && root.force_recheck);
            assert_eq!(root.cursor.as_deref(), Some("cursor-next"));
            assert_eq!(root.resumed_pages, 1);
        }
    }

    #[test]
    fn pause_stop_keeps_progress_and_resume_continues_from_durable_cursor() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-stop-pause");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, _epoch1) = seed_partial_scan(&ns, 7);
        let job = p2_job(&source, 7);
        persist_stop(&job, "paused").expect("pause stop commits");
        let conn = db::get().lock().unwrap();
        let state: (String, String, String) = conn.query_row(
            "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1),
                    (SELECT state FROM remote_scan_run WHERE source_id=?1),
                    (SELECT status FROM remote_scan_config WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!(state, ("paused".into(), "PAUSED".into(), "paused".into()));
        let kept: (i64,i64,i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!(kept, (1,1,1), "pause keeps durable progress/preview");
        // Same logical scan rotation + rebind + frontier rebuild continues mid-directory.
        let epoch2 = persistence::advance_logical_scan_on(&conn, &source, 1, "/", 8).unwrap().unwrap();
        persistence::rebind_resumed_epoch_on(&conn, &source, 1, &epoch2).unwrap();
        let tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch2, "/", "full", false).unwrap();
        let root = tasks.iter().find(|t| t.logical_path == "/").expect("root progress resumes");
        assert_eq!(root.cursor.as_deref(), Some("cursor-next"));
        assert_eq!(root.resumed_pages, 1);
        assert!(!tasks.iter().any(|t| t.logical_path == "/later"), "pending rows are claimed from the durable queue, not seeded twice");
        let later = persistence::take_pending_task_for_session(&conn, &source, 1, 8).unwrap().expect("pending task is claimable in the new epoch");
        assert_eq!(later.logical_path, "/later");
        assert_eq!(later.cursor.as_deref(), Some("later-cursor"));
        assert_eq!(later.resumed_pages, 2);
    }

    #[test]
    fn paused_scan_can_be_cancelled_after_worker_restart_and_is_cleaned() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-pause-cancel");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let (source, _epoch) = seed_partial_scan(&ns, 7);
        let job = p2_job(&source, 7);
        persist_stop(&job, "paused").expect("pause stop commits");
        // Simulate app restart: no live worker/job entry remains.
        drop(job);
        jobs().lock().unwrap().remove(&source);
        remote_scan_cancel(source.clone()).expect("paused persisted scan can be cancelled");
        let conn = db::get().lock().unwrap();
        let state: (String, String, String, String) = conn.query_row(
            "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1),
                    (SELECT error_code FROM remote_scan_state WHERE source_id=?1),
                    (SELECT state FROM remote_scan_run WHERE source_id=?1),
                    (SELECT status FROM remote_scan_config WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).unwrap();
        assert_eq!(state, ("Failed".into(), "cancelled".into(), "CANCELLED".into(), "cancelled".into()));
        let leftovers: (i64,i64,i64,i64,i64,i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_pending WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_cover_stage WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        ).unwrap();
        assert_eq!(leftovers, (0,0,0,0,0,0));
        let cancelled_jobs: i64 = conn.query_row("SELECT COUNT(*) FROM remote_cover_job WHERE source_id=?1 AND state='cancelled'", [&source], |r| r.get(0)).unwrap();
        assert_eq!(cancelled_jobs, 1);
    }

    struct PagedFailureAdapter {
        pages: Mutex<std::collections::VecDeque<Result<(Vec<crate::remote_scan::model::RemoteEntry>, Option<String>), crate::remote_scan::adapter::RemoteScanError>>>,
    }
    impl crate::remote_scan::adapter::RemoteProviderAdapter for PagedFailureAdapter {
        fn list(&self, _path: &str, _cursor: Option<&str>) -> Result<(Vec<crate::remote_scan::model::RemoteEntry>, Option<String>), crate::remote_scan::adapter::RemoteScanError> {
            self.pages.lock().unwrap().pop_front().expect("configured page")
        }
        fn read_range(&self, _path: &str, _offset: u64, _length: u64) -> Result<Vec<u8>, crate::remote_scan::adapter::RemoteScanError> {
            Err(crate::remote_scan::adapter::RemoteScanError::Unsupported)
        }
        fn read_file_limited(&self, _path: &str, _max_bytes: u64) -> Result<Vec<u8>, crate::remote_scan::adapter::RemoteScanError> {
            Err(crate::remote_scan::adapter::RemoteScanError::Unsupported)
        }
        fn normalize_path(&self, path: &str) -> String { normalize_path(path) }
        fn capabilities(&self, _path: &str, _fingerprint: &str) -> Result<crate::remote_scan::adapter::RemoteCapabilities, crate::remote_scan::adapter::RemoteScanError> {
            Ok(crate::remote_scan::adapter::RemoteCapabilities::default())
        }
    }

    #[test]
    fn permanent_failure_after_partial_pages_clears_progress_and_finalizes_partial() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-partial-permanent-fail");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        let epoch;
        {
            let conn = db::get().lock().unwrap();
            conn.execute(
                "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)",
                params![&source, format!("{ns}-fp")],
            ).unwrap();
            epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", 7).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
        }
        let first_page = crate::remote_scan::model::RemoteEntry {
            name: "a.cbz".into(), logical_path: "/a.cbz".into(), provider_path: None,
            is_dir: false, size: Some(1), mtime: None,
            asset_kind: crate::remote_scan::model::RemoteAssetKind::ArchiveFile,
        };
        let adapter = Arc::new(PagedFailureAdapter {
            pages: Mutex::new(std::collections::VecDeque::from([
                Ok((vec![first_page], Some("cursor-2".into()))),
                Err(crate::remote_scan::adapter::RemoteScanError::Forbidden),
            ])),
        });
        let sink_impl = Arc::new(SqliteScanSink::new(7, false).with_source(&source));
        let sink: Arc<dyn crate::remote_scan::engine::ScanCommitSink> = sink_impl.clone();
        let engine = crate::remote_scan::engine::RemoteScanEngine::from_dyn(
            adapter, sink, 8, 8, crate::remote_scan::engine::RetryPolicy::default(), CancellationToken::new(),
        );
        engine.enqueue_directory(ScanDirectoryTask::new(&source, "/", 1).with_session_epoch(epoch.clone())).unwrap();
        let mut steps = 0;
        while engine.run_next().unwrap() {
            steps += 1;
            assert!(steps < 10, "failed directory must not loop forever");
        }
        let conn = db::get().lock().unwrap();
        let leftovers: (i64, i64, i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                    (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!(leftovers, (0, 0, 0), "permanent failure must clear partial pages/progress/preview of that directory");
        let failed: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id=?1 AND state='failed'", [&source], |r| r.get(0)).unwrap();
        assert_eq!(failed, 1);
        let resume_tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch, "/", "full", false).unwrap();
        assert!(resume_tasks.is_empty(), "permanently failed directory must not be re-enqueued on resume: {resume_tasks:?}");
        let partial = persistence::finalize_scan_fenced(&conn, &source, 1, &epoch, "/", "full", None, None)
            .expect("permanent directory failure after partial pages must reach PARTIAL, not storage error");
        assert!(partial, "conclusion must be PARTIAL");
        let terminal: (String, String, String) = conn.query_row(
            "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1),
                    (SELECT state FROM remote_scan_run WHERE source_id=?1),
                    (SELECT error_code FROM remote_scan_state WHERE source_id=?1)",
            [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!(terminal, ("Failed".into(), "PARTIAL".into(), "partialDirectories".into()));
    }

    struct OpaqueMappingAdapter {
        requests: Mutex<Vec<String>>,
        path_ids: Mutex<std::collections::HashMap<String, String>>,
    }
    impl OpaqueMappingAdapter {
        fn new() -> Self { Self { requests: Mutex::new(Vec::new()), path_ids: Mutex::new(std::collections::HashMap::new()) } }
    }
    impl crate::remote_scan::adapter::RemoteProviderAdapter for OpaqueMappingAdapter {
        fn list(&self, path: &str, cursor: Option<&str>) -> Result<(Vec<crate::remote_scan::model::RemoteEntry>, Option<String>), crate::remote_scan::adapter::RemoteScanError> {
            self.list_page(path, cursor)
        }
        fn list_page(&self, path: &str, _cursor: Option<&str>) -> Result<(Vec<crate::remote_scan::model::RemoteEntry>, Option<String>), crate::remote_scan::adapter::RemoteScanError> {
            self.requests.lock().unwrap().push(path.to_string());
            match path {
                "/0" => {
                    self.path_ids.lock().unwrap().insert("/0/sub".into(), "fid-sub".into());
                    Ok((vec![crate::remote_scan::model::RemoteEntry {
                        name: "sub".into(), logical_path: "/0/sub".into(), provider_path: Some("fid-sub".into()),
                        is_dir: true, size: None, mtime: None,
                        asset_kind: crate::remote_scan::model::RemoteAssetKind::PlainDir,
                    }], None))
                }
                "/0/sub" => {
                    if self.path_ids.lock().unwrap().get(path).map(String::as_str) != Some("fid-sub") {
                        return Err(crate::remote_scan::adapter::RemoteScanError::MalformedResponse("opaque_path_not_registered".into()));
                    }
                    Ok((vec![crate::remote_scan::model::RemoteEntry {
                        name: "book.txt".into(), logical_path: "/0/sub/book.txt".into(), provider_path: Some("fid-book".into()),
                        is_dir: false, size: Some(9), mtime: None,
                        asset_kind: crate::remote_scan::model::RemoteAssetKind::PlainDir,
                    }], None))
                }
                _ => Err(crate::remote_scan::adapter::RemoteScanError::MalformedResponse("unexpected_opaque_path".into())),
            }
        }
        fn supports_list_pages(&self) -> bool { true }
        fn read_range(&self, _path: &str, _offset: u64, _length: u64) -> Result<Vec<u8>, crate::remote_scan::adapter::RemoteScanError> {
            Err(crate::remote_scan::adapter::RemoteScanError::Unsupported)
        }
        fn read_file_limited(&self, _path: &str, _max_bytes: u64) -> Result<Vec<u8>, crate::remote_scan::adapter::RemoteScanError> {
            Err(crate::remote_scan::adapter::RemoteScanError::Unsupported)
        }
        fn normalize_path(&self, path: &str) -> String { normalize_path(path) }
        fn register_path(&self, logical_path: &str, provider_path: &str) {
            self.path_ids.lock().unwrap().insert(normalize_path(logical_path), provider_path.to_string());
        }
        fn capabilities(&self, _path: &str, _fingerprint: &str) -> Result<crate::remote_scan::adapter::RemoteCapabilities, crate::remote_scan::adapter::RemoteScanError> {
            Ok(crate::remote_scan::adapter::RemoteCapabilities::default())
        }
    }

    #[test]
    fn opaque_nested_directory_keeps_logical_hierarchy_across_worker_rebuild() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-opaque-route");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        let epoch;
        {
            let conn = db::get().lock().unwrap();
            conn.execute(
                "INSERT INTO book_sources(id,type,name,path,root_id,fingerprint) VALUES(?1,'quark','fixture','/0','0',?2)",
                params![&source, format!("{ns}-fp")],
            ).unwrap();
            epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/0", 7).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'quark','/0','full',1,'running',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
        }
        // First worker only finishes root, then is dropped (simulated crash).
        let adapter1 = Arc::new(OpaqueMappingAdapter::new());
        let sink1_impl = Arc::new(SqliteScanSink::new(7, false).with_source(&source));
        let sink1: Arc<dyn crate::remote_scan::engine::ScanCommitSink> = sink1_impl.clone();
        let engine1 = crate::remote_scan::engine::RemoteScanEngine::from_dyn(
            adapter1.clone(), sink1, 8, 8, crate::remote_scan::engine::RetryPolicy::default(), CancellationToken::new(),
        );
        engine1.enqueue_directory(ScanDirectoryTask::new(&source, "/0", 1).with_session_epoch(epoch.clone())).unwrap();
        assert!(engine1.run_next().unwrap());
        assert_eq!(adapter1.requests.lock().unwrap().as_slice(), &["/0".to_string()]);
        drop(engine1);
        drop(adapter1);

        let (tasks, adapter2) = {
            let conn = db::get().lock().unwrap();
            let tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch, "/0", "full", false).unwrap();
            let adapter2 = Arc::new(OpaqueMappingAdapter::new());
            register_persisted_adapter_routes(&conn, adapter2.as_ref(), &source);
            crate::remote_scan::adapter::RemoteProviderAdapter::register_path(adapter2.as_ref(), "/0", "0");
            (tasks, adapter2)
        };
        assert_eq!(tasks.iter().map(|t| t.logical_path.as_str()).collect::<Vec<_>>(), vec!["/0/sub"]);
        let sink2_impl = Arc::new(SqliteScanSink::new(7, false).with_source(&source));
        let sink2: Arc<dyn crate::remote_scan::engine::ScanCommitSink> = sink2_impl.clone();
        let engine2 = crate::remote_scan::engine::RemoteScanEngine::from_dyn(
            adapter2.clone(), sink2, 8, 8, crate::remote_scan::engine::RetryPolicy::default(), CancellationToken::new(),
        );
        engine2.mark_resumed_epoch(&epoch);
        engine2.activate_frontier(source.clone(), 1);
        engine2.seed_resume_tasks(tasks);
        let mut steps = 0;
        while engine2.run_next().unwrap() {
            steps += 1;
            assert!(steps < 10);
        }
        assert_eq!(adapter2.requests.lock().unwrap().as_slice(), &["/0/sub".to_string()], "adapter must receive the logical parent path, not fid-sub");
        let conn = db::get().lock().unwrap();
        let sub_json: String = conn.query_row(
            "SELECT entries_json FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=1 AND logical_path='/0/sub' AND directory_complete=1",
            [&source], |r| r.get(0),
        ).unwrap();
        let sub_entries: Vec<crate::remote_scan::model::RemoteEntry> = serde_json::from_str(&sub_json).unwrap();
        assert_eq!(sub_entries.iter().map(|e| e.logical_path.as_str()).collect::<Vec<_>>(), vec!["/0/sub/book.txt"]);
        let preview_parent: String = conn.query_row(
            "SELECT parent_asset_id FROM remote_scan_preview WHERE source_id=?1 AND generation=1 AND logical_path='/0/sub/book.txt'",
            [&source], |r| r.get(0),
        ).unwrap();
        assert_eq!(preview_parent, db::library_index_id(&format!("{ns}-fp"), "/0/sub"));
        assert!(!persistence::finalize_scan_fenced(&conn, &source, 1, &epoch, "/0", "full", None, None).unwrap());
        let view = crate::remote_scan::catalog::directory_view_on(&conn, &source, "/0/sub", 0, 200).unwrap();
        assert_eq!(view.entries.iter().map(|e| e.logical_path.as_str()).collect::<Vec<_>>(), vec!["/0/sub/book.txt"]);
        assert!(view.listing_complete);
        let terminal: String = conn.query_row("SELECT state FROM remote_scan_run WHERE source_id=?1", [&source], |r| r.get(0)).unwrap();
        assert_eq!(terminal, "ENUMERATED");
    }

    #[test]
    fn cancel_and_storage_errors_keep_partial_progress_for_resume() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-cancel-storage-preserve");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        for (index, injected) in [
            crate::remote_scan::adapter::RemoteScanError::Cancelled,
            crate::remote_scan::adapter::RemoteScanError::Io("injected storage failure".into()),
        ].into_iter().enumerate() {
            let source = format!("{ns}-source-{index}");
            let epoch;
            {
                let conn = db::get().lock().unwrap();
                conn.execute(
                    "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)",
                    params![&source, format!("{ns}-fp-{index}")],
                ).unwrap();
                epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", 7).unwrap();
                conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
                conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
                persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
            }
            let first_page = crate::remote_scan::model::RemoteEntry {
                name: "a.cbz".into(), logical_path: "/a.cbz".into(), provider_path: None,
                is_dir: false, size: Some(1), mtime: None,
                asset_kind: crate::remote_scan::model::RemoteAssetKind::ArchiveFile,
            };
            let adapter = Arc::new(PagedFailureAdapter {
                pages: Mutex::new(std::collections::VecDeque::from([
                    Ok((vec![first_page], Some("cursor-2".into()))),
                    Err(injected.clone()),
                ])),
            });
            let sink_impl = Arc::new(SqliteScanSink::new(7, false).with_source(&source));
            let sink: Arc<dyn crate::remote_scan::engine::ScanCommitSink> = sink_impl.clone();
            let engine = crate::remote_scan::engine::RemoteScanEngine::from_dyn(
                adapter, sink, 8, 8, crate::remote_scan::engine::RetryPolicy::default(), CancellationToken::new(),
            );
            engine.enqueue_directory(ScanDirectoryTask::new(&source, "/", 1).with_session_epoch(epoch.clone())).unwrap();
            let error = engine.run_next().expect_err("cancellation/storage must propagate as an error");
            assert_eq!(error, injected);
            let conn = db::get().lock().unwrap();
            let kept: (i64, i64, i64, i64, i64) = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                        (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                        (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1),
                        (SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id=?1),
                        (SELECT COUNT(*) FROM remote_scan_pending WHERE source_id=?1)",
                [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            ).unwrap();
            assert_eq!(kept, (1, 1, 1, 0, 0), "cancelled/storage failures must not write failed rows or delete committed progress: {injected:?}");
            let tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch, "/", "full", false).unwrap();
            let root = tasks.iter().find(|t| t.logical_path == "/").expect("directory must remain resumable");
            assert_eq!(root.cursor.as_deref(), Some("cursor-2"));
            assert_eq!(root.resumed_pages, 1);
            drop(conn);
        }
    }

    #[test]
    fn failed_directory_cleanup_escapes_like_and_bumps_view_revision() {
        let _guard = crate::test_globals::db_test_lock();
        let ns = crate::test_globals::namespace("p2-like-escape");
        let _rows = crate::test_globals::ScopedRows::new(&ns);
        let source = format!("{ns}-source");
        let epoch;
        {
            let conn = db::get().lock().unwrap();
            conn.execute(
                "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)",
                params![&source, format!("{ns}-fp")],
            ).unwrap();
            epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", 7).unwrap();
            conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
            conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
            persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
        }
        let insert_preview = |conn: &rusqlite::Connection, path: &str, parent: &str| {
            conn.execute(
                "INSERT OR REPLACE INTO remote_scan_preview(source_id,generation,asset_id,parent_asset_id,logical_path,name,entry_type,asset_kind,source_fingerprint,session_epoch,sort_key)
                 VALUES(?1,1,?2,?3,?4,?5,'file','ArchiveFile',?6,?7,'k')",
                params![&source, format!("asset-{}", path.replace('/', "_")), parent, path, path.rsplit('/').next().unwrap_or(path), format!("{ns}-fp"), &epoch],
            ).unwrap();
        };
        let preview_count = |conn: &rusqlite::Connection, path: &str| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1 AND logical_path=?2", params![&source, path], |r| r.get(0)).unwrap()
        };
        // R7 fresh-attempt cleanup in commit_listing_page_fenced.
        {
            let conn = db::get().lock().unwrap();
            insert_preview(&conn, "/foo_bar/own.cbz", "parent-own");
            insert_preview(&conn, "/foo/bar/sibling.cbz", "parent-sibling");
            insert_preview(&conn, "/Foo_bar/case.cbz", "parent-case");
            persistence::commit_listing_page_fenced(
                &conn, &source, "/foo_bar", &[], 1, &epoch, "fresh", Some("c2"),
                &crate::remote_scan::model::RemoteAssetKind::PlainDir, false, false, false, false, false, false,
            ).unwrap();
            assert_eq!(preview_count(&conn, "/foo_bar/own.cbz"), 0, "own descendant removed");
            assert_eq!(preview_count(&conn, "/foo/bar/sibling.cbz"), 1, "underscore in /foo_bar must not wildcard-match /foo/bar");
            assert_eq!(preview_count(&conn, "/Foo_bar/case.cbz"), 1, "case-only sibling subtree must survive");
            // Literal percent / backslash-style metadata in a directory name.
            insert_preview(&conn, "/pct%dir/own.cbz", "parent-pct-own");
            insert_preview(&conn, "/pctXdir/sibling.cbz", "parent-pct-sibling");
            persistence::commit_listing_page_fenced(
                &conn, &source, "/pct%dir", &[], 1, &epoch, "fresh2", Some("c3"),
                &crate::remote_scan::model::RemoteAssetKind::PlainDir, false, false, false, false, false, false,
            ).unwrap();
            assert_eq!(preview_count(&conn, "/pct%dir/own.cbz"), 0, "literal percent directory's own descendant removed");
            assert_eq!(preview_count(&conn, "/pctXdir/sibling.cbz"), 1, "percent must not wildcard-match sibling");
        }
        // R7 materialize_preview_listing must use the same exact prefix.
        {
            let conn = db::get().lock().unwrap();
            insert_preview(&conn, "/foo_bar/own.cbz", "parent-own");
            insert_preview(&conn, "/foo/bar/sibling.cbz", "parent-sibling");
            insert_preview(&conn, "/Foo_bar/case.cbz", "parent-case");
            persistence::materialize_preview_listing(
                &conn, &source, "/foo_bar", &[], 1, &epoch, "fp", crate::remote_scan::model::RemoteAssetKind::PlainDir,
            ).unwrap();
            assert_eq!(preview_count(&conn, "/foo_bar/own.cbz"), 0);
            assert_eq!(preview_count(&conn, "/foo/bar/sibling.cbz"), 1);
            assert_eq!(preview_count(&conn, "/Foo_bar/case.cbz"), 1);
        }
        // R7/R8 permanent failure cleanup + revision notification.
        {
            use crate::remote_scan::engine::ScanCommitSink as _;
            let before;
            {
                let conn = db::get().lock().unwrap();
                insert_preview(&conn, "/foo_bar/own.cbz", "parent-own");
                insert_preview(&conn, "/foo/bar/sibling.cbz", "parent-sibling");
                insert_preview(&conn, "/Foo_bar/case.cbz", "parent-case");
                before = crate::remote_scan::cover_store::view_revision(&conn, &source).unwrap();
            }
            let sink = SqliteScanSink::new(7, false).with_source(&source);
            let task = ScanDirectoryTask::new(&source, "/foo_bar", 1).with_session_epoch(epoch.clone());
            crate::remote_scan::cover_revision_stream::reset_wake_decided_count();
            sink.record_directory_failure(&task, &crate::remote_scan::adapter::RemoteScanError::Forbidden).unwrap();
            assert_eq!(crate::remote_scan::cover_revision_stream::wake_decided_count(), 1, "cleanup that removed preview must notify once after commit");
            let conn = db::get().lock().unwrap();
            assert_eq!(preview_count(&conn, "/foo_bar/own.cbz"), 0);
            assert_eq!(preview_count(&conn, "/foo/bar/sibling.cbz"), 1, "sibling subtree preview must survive");
            assert_eq!(preview_count(&conn, "/Foo_bar/case.cbz"), 1, "case-only sibling preview must survive");
            let after = crate::remote_scan::cover_store::view_revision(&conn, &source).unwrap();
            assert!(after > before, "cleaning failed-directory preview must bump the view revision");
            let failed: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id=?1 AND state='failed'", [&source], |r| r.get(0)).unwrap();
            assert_eq!(failed, 1);
        }
    }

    #[test]
    fn worker_failure_decision_only_directory_scoped_errors_become_partial() {
        use crate::remote_scan::adapter::RemoteScanError as E;
        for error in [
            E::Provider("request_queue_full".into()),
            E::Unsupported,
            E::RangeUnavailable,
            E::Io("listing_page_commit_failed".into()),
            E::Cancelled,
            E::RateLimited { retry_after_ms: Some(1) },
            E::TransientNetwork("transient".into()),
            E::Unauthorized,
        ] {
            let decision = worker_failure_decision(&Err(error.clone()));
            assert!(matches!(decision, WorkerFailureDecision::Interrupted(_)), "{error:?} must not finalize as PARTIAL: {decision:?}");
        }
        for error in [
            E::DirectoryForbidden,
            E::Forbidden,
            E::NotFound,
            E::MalformedResponse("bad_page".into()),
            E::HttpStatus { stage: "list".into(), status: 500 },
        ] {
            let decision = worker_failure_decision(&Err(error.clone()));
            assert_eq!(decision, WorkerFailureDecision::Partial(error_code(&error)), "directory-scoped errors keep PARTIAL: {error:?}");
        }
        assert_eq!(worker_failure_decision(&Ok(())), WorkerFailureDecision::Complete);
    }

    #[test]
    fn worker_non_directory_errors_keep_progress_or_empty_root_and_resume_without_partial() {
        let _guard = crate::test_globals::db_test_lock();
        use crate::remote_scan::adapter::RemoteScanError as E;
        let errors = [
            E::Provider("request_queue_full".into()),
            E::Unsupported,
            E::RangeUnavailable,
        ];
        let mut idx = 0usize;
        for error in errors {
            for with_progress in [false, true] {
                idx += 1;
                let ns = crate::test_globals::namespace(&format!("p2-worker-recover-{idx}"));
                let _rows = crate::test_globals::ScopedRows::new(&ns);
                let source = format!("{ns}-source");
                let epoch;
                {
                    let conn = db::get().lock().unwrap();
                    conn.execute(
                        "INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES(?1,'webdav','fixture','/',?2)",
                        params![&source, format!("{ns}-fp")],
                    ).unwrap();
                    epoch = persistence::bind_scan_epoch(&conn, &source, 1, "/", 7).unwrap();
                    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Running','Snapshot',1)", [&source]).unwrap();
                    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES(?1,'webdav','/','full',1,'running',1)", [&source]).unwrap();
                    persistence::set_scan_run_state_on(&conn, &source, 1, "SCANNING", None, 0, false).unwrap();
                    if with_progress {
                        let entry = crate::remote_scan::model::RemoteEntry {
                            name: "p1.cbz".into(), logical_path: "/p1.cbz".into(), provider_path: None,
                            is_dir: false, size: Some(1), mtime: None,
                            asset_kind: crate::remote_scan::model::RemoteAssetKind::ArchiveFile,
                        };
                        persistence::commit_listing_page_fenced(
                            &conn, &source, "/", &[entry], 1, &epoch, "pf", Some("cur"),
                            &crate::remote_scan::model::RemoteAssetKind::ArchiveFile,
                            false, false, false, false, false, false,
                        ).unwrap();
                    }
                }
                let job = p2_job(&source, 7);
                jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
                let code = error_code(&error);
                finalize_worker_outcome(&job, 1, &epoch, Err(error.clone()));
                {
                    let status = job.status.lock().unwrap();
                    assert_eq!(status.status, "degraded", "worker memory state must be degraded for {error:?}");
                    assert_eq!(status.error_code.as_deref(), Some(code));
                }
                // Simulate the worker thread exiting (ScanCompletionGuard sets completion=true).
                *job.completion.state.lock().unwrap() = Some(true);
                let dto = remote_scan_status(source.clone()).expect("live degraded DTO");
                assert_eq!(dto.status, "degraded");
                assert_eq!(dto.error_code.as_deref(), Some(code));
                assert_eq!(dto.source_state, "", "PAUSED ledger is cleared for degraded status, never shown as PARTIAL/ENUMERATED");
                assert_eq!(dto.failed_directories, 0);
                assert!(!dto.discovery_complete);
                assert!(jobs().lock().unwrap().contains_key(&source), "non-retry error keeps its visible job until next start");
                {
                    let conn = db::get().lock().unwrap();
                    let state: (String, String, String) = conn.query_row(
                        "SELECT (SELECT status FROM remote_scan_state WHERE source_id=?1),
                                (SELECT error_code FROM remote_scan_state WHERE source_id=?1),
                                (SELECT state FROM remote_scan_run WHERE source_id=?1)",
                        [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    ).unwrap();
                    assert_eq!(state, ("interrupted".into(), code.into(), "PAUSED".into()));
                    let failed: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id=?1", [&source], |r| r.get(0)).unwrap();
                    assert_eq!(failed, 0, "{error:?} must never record a permanently failed directory");
                    let (pages, prog, preview): (i64, i64, i64) = conn.query_row(
                        "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id=?1),
                                (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1),
                                (SELECT COUNT(*) FROM remote_scan_preview WHERE source_id=?1)",
                        [&source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    ).unwrap();
                    let expected = if with_progress { 1 } else { 0 };
                    assert_eq!((pages, prog, preview), (expected, expected, expected), "pages/progress/preview must be preserved on non-directory failure");
                    let stage: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1", [&source], |r| r.get(0)).unwrap();
                    assert_eq!(stage, 0, "terminal function must NOT have entered finalize/publish");
                    assert!(persistence::finalize_scan_fenced(&conn, &source, 1, &epoch, "/", "full", None, None).is_err(), "interrupted error must not finalize as PARTIAL");
                }
                {
                    jobs().lock().unwrap().remove(&source);
                    let cold = remote_scan_status(source.clone()).expect("interrupted DTO after process exit");
                    assert_eq!(cold.status, "interrupted");
                    assert_eq!(cold.source_state, "", "an interrupted worker is not a user pause");
                    jobs().lock().unwrap().insert(source.clone(), Arc::clone(&job));
                }
                {
                    let conn = db::get().lock().unwrap();
                    let epoch2 = persistence::advance_logical_scan_on(&conn, &source, 1, "/", 8).unwrap().unwrap();
                    persistence::rebind_resumed_epoch_on(&conn, &source, 1, &epoch2).unwrap();
                    let tasks = persistence::rebuild_resume_frontier_on(&conn, &source, 1, &epoch2, "/", "full", false).unwrap();
                    let root = tasks.iter().find(|t| t.logical_path == "/").expect("root must be recoverable after non-directory error");
                    if with_progress {
                        assert_eq!(root.cursor.as_deref(), Some("cur"));
                        assert_eq!(root.resumed_pages, 1);
                    } else {
                        assert_eq!(root.cursor, None);
                    }
                }
                jobs().lock().unwrap().remove(&source);
            }
        }
    }
}
