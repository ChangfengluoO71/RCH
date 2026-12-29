use super::adapter::{RemoteProviderAdapter, RemoteScanError, ScanListingGuarantee};
use super::persistence::StagedDirectorySummary;
use super::model::{
    classify, classify_directory, fingerprint, is_ignored_name, normalize_path, RemoteAssetKind,
    RemoteEntry,
};
use crate::reader::{blocking_request_governor, RequestPriority};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

// Unused legacy bound (kept for reference): the per-directory limit is the
// entry budget below, and `pages_per_pass` is the scheduling time slice.
#[allow(dead_code)]
const MAX_LIST_PAGES: usize = 256;
const MAX_DIRECTORY_ENTRIES: usize = 20_000;
/// Default pause before a retryable failure lets the scan continue.
pub const DEFAULT_RETRY_HINT_MS: u64 = 60_000;
/// Directory pages committed per attempt before the cursor returns to the
/// durable frontier.
pub const DEFAULT_PAGES_PER_PASS: usize = 20;
/// Pause for auth failures: retry only when the user has re-authorised (or
/// after a long idle period).
pub const USER_ACTION_RETRY_HINT_MS: u64 = 10 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[flutter_rust_bridge::frb(ignore)]
pub struct ScanDirectoryTask {
    pub source_id: String,
    pub logical_path: String,
    pub generation: i64,
    pub session_epoch: String,
    pub incremental: bool,
    /// Manual incremental scans bypass the normal directory TTL once, while
    /// automatic/background scans continue to reuse a fresh listing.
    pub force_recheck: bool,
    /// Logical scan (generation) the task is attributed to when it was
    /// re-tagged by `bind_resumed_epoch`; `None` means `generation` itself.
    pub copy_generation: Option<i64>,
    /// Opaque page cursor persisted when an earlier epoch stopped between
    /// pages of this directory.  Evidence only: for providers without a
    /// verified snapshot the cursor is a progress hint, never a completeness
    /// guarantee.
    pub cursor: Option<String>,
    /// Number of pages already folded into the overlap set for this
    /// directory by an earlier epoch (0 for a fresh directory).
    pub resumed_pages: u32,
}

impl ScanDirectoryTask {
    pub fn new(
        source_id: impl Into<String>,
        logical_path: impl Into<String>,
        generation: i64,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            logical_path: normalize_path(&logical_path.into()),
            generation,
            session_epoch: String::new(),
            incremental: false,
            force_recheck: false,
            copy_generation: None,
            cursor: None,
            resumed_pages: 0,
        }
    }

    pub fn with_session_epoch(mut self, session_epoch: impl Into<String>) -> Self {
        self.session_epoch = session_epoch.into();
        self
    }

    pub fn incremental(mut self) -> Self {
        self.incremental = true;
        self
    }

    pub fn force_recheck(mut self) -> Self {
        self.force_recheck = true;
        self
    }

    /// Queued under `generation` because it was replayed from an earlier epoch
    /// of the same logical scan; commit-time it is attributed to the current
    /// logical scan instead of the (now stale) generation it carries.
    pub fn replaying(mut self, generation: i64) -> Self {
        self.copy_generation = Some(generation);
        self
    }

    pub fn with_cursor(mut self, cursor: Option<String>, resumed_pages: u32) -> Self {
        self.cursor = cursor;
        self.resumed_pages = resumed_pages;
        self
    }
}

/// Why a directory could not be listed (after the in-task retries).
///
/// * `Retryable` — rate limit / transient network: wait for the provider
///   window and continue the same logical scan.
/// * `AuthPaused` — 401 / auth expired: pause the scan until the account is
///   re-authorised (or the long user-action window passes); never keep
///   hammering every remaining directory with a dead session.
/// * `Permanent` — directory-scoped refusal (403 on one folder), 404 or a
///   malformed response: recorded as a failed directory (PARTIAL) without
///   stopping the walk of unrelated directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[flutter_rust_bridge::frb(ignore)]
pub enum DirectoryFailureClass {
    Permanent,
    Retryable,
    AuthPaused,
}

pub fn classify_directory_failure(error: &RemoteScanError) -> DirectoryFailureClass {
    match error {
        RemoteScanError::RateLimited { .. } | RemoteScanError::TransientNetwork(_) => {
            DirectoryFailureClass::Retryable
        }
        RemoteScanError::Unauthorized => DirectoryFailureClass::AuthPaused,
        _ => DirectoryFailureClass::Permanent,
    }
}

/// Only these provider errors are scoped to one directory and proven
/// permanent. Generic storage (Io), cancellation, unsupported features and
/// provider-wide failures must never be recorded as a permanently failed
/// directory nor clear durable page progress.
pub fn is_directory_scoped_failure(error: &RemoteScanError) -> bool {
    matches!(
        error,
        RemoteScanError::DirectoryForbidden
            | RemoteScanError::Forbidden
            | RemoteScanError::NotFound
            | RemoteScanError::MalformedResponse(_)
            | RemoteScanError::HttpStatus { .. }
    )
}

/// 保留给扫描可见性审计/回归对照；当前发布判定由引擎主流程内联完成。
#[allow(dead_code)]
fn is_significant(entry: &RemoteEntry) -> bool {
    if entry.is_dir {
        return true;
    }
    matches!(
        entry.asset_kind,
        RemoteAssetKind::ArchiveFile | RemoteAssetKind::ImageFile
    )
}

/// Merge the directory classification of one more page into the running
/// classification (ArchiveFile dominates ImageFolder, PlainDir is the base).
fn merge_directory_kind(current: &mut RemoteAssetKind, entry_kind: &RemoteAssetKind) {
    if matches!(current, RemoteAssetKind::ContainerDir) {
        return;
    }
    if matches!(entry_kind, RemoteAssetKind::ArchiveFile) {
        *current = RemoteAssetKind::ContainerDir;
    } else if matches!(entry_kind, RemoteAssetKind::ImageFile)
        && !matches!(current, RemoteAssetKind::ImageFolder)
    {
        *current = RemoteAssetKind::ImageFolder;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[flutter_rust_bridge::frb(ignore)]
pub struct CoverTask {
    pub source_id: String,
    pub logical_path: String,
    pub fingerprint: String,
    pub profile: String,
    pub generation: i64,
    pub session_epoch: String,
    /// 海报墙从上往下的位置（同一目录内自然序，0 最靠前）。
    pub queue_order: i64,
}

#[derive(Debug, Clone)]
#[flutter_rust_bridge::frb(ignore)]
pub struct CommittedDirectory {
    pub source_id: String,
    pub logical_path: String,
    pub generation: i64,
    pub session_epoch: String,
    pub fingerprint: String,
    pub asset_kind: RemoteAssetKind,
    pub entries: Vec<RemoteEntry>,
    pub incremental: bool,
    /// False when the page budget stopped before the directory ended.
    pub directory_complete: bool,
    /// `true` when the listing ended with a termination the provider's
    /// guarantee marks as authoritative.  `false` means every page we asked
    /// for arrived, but the end-of-directory itself is not proven (offset or
    /// page-number providers, heuristic short-page termination).
    pub completion_verified: bool,
    /// Whether the resumed page overlapped the previous page of this scan.
    pub overlap: bool,
    /// Whether this task was started by an explicit/deep recheck.
    pub force_recheck: bool,
}

#[flutter_rust_bridge::frb(ignore)]
pub trait ScanCommitSink: Send + Sync {
    fn previous_fingerprint(
        &self,
        _source_id: &str,
        _logical_path: &str,
    ) -> Result<Option<String>, RemoteScanError> {
        Ok(None)
    }
    /// Whether an unchanged directory should be listed again during an
    /// incremental walk.  Providers rarely expose a trustworthy recursive
    /// version, so descendants are revisited once their local TTL expires.
    /// Implementations may override this with a durable `recheck_after`
    /// lookup; the default keeps older test/fake sinks conservative.
    fn should_recheck_directory(
        &self,
        _source_id: &str,
        _logical_path: &str,
    ) -> Result<bool, RemoteScanError> {
        Ok(true)
    }

    /// 该目录下是否存在"大小未知"的文件条目（`library_index.size IS NULL`）。
    ///
    /// 2026-09-22（真机自愈）：旧版本索引把 size 写成 NULL（Dart 侧列表未带上 size），
    /// 而增量扫描只比对指纹 —— **新旧两侧都没有 size ⇒ 指纹相同 ⇒ 永不重新列目录**
    /// ⇒ 封面拿不到大小（`cover_size_missing`，实测 212 个）。这里给出一个自愈信号，
    /// 调用方在**既有 TTL 门控**下把这类目录重新列一次，让远端真实 size 落库。
    /// 默认 `false`：既有测试与假 sink 行为完全不变。
    fn has_unknown_sizes(
        &self,
        _source_id: &str,
        _logical_path: &str,
    ) -> Result<bool, RemoteScanError> {
        Ok(false)
    }
    fn stage_directory(&self, directory: CommittedDirectory) -> Result<(), RemoteScanError>;
    fn enqueue_cover(&self, task: CoverTask) -> Result<(), RemoteScanError>;
    fn spill_directory(&self, _task: ScanDirectoryTask) -> Result<(), RemoteScanError> {
        Err(RemoteScanError::Io("pending_store_unavailable".into()))
    }
    fn take_spilled_directory(
        &self,
        _source_id: &str,
        _generation: i64,
    ) -> Result<Option<ScanDirectoryTask>, RemoteScanError> {
        Ok(None)
    }
    /// Task queue hand-off: the engine finished draining the in-memory queue
    /// for this pass.  `retry_in_ms` is set when a directory failed with a
    /// retryable error (pause before the same logical scan continues);
    /// `frontier_empty=false` means only the per-pass page budget ran out
    /// while the durable frontier still has work.  `not_before_ms` carries a
    /// persisted retry deadline (zero = none).
    fn on_frontier_drained(
        &self,
        _retry_in_ms: Option<u64>,
        _frontier_empty: bool,
        _not_before_ms: i64,
    ) -> Result<(), RemoteScanError> {
        Ok(())
    }
    /// A directory failed permanently (for example permission denied).  The
    /// sink records it so the source-level state machine can report PARTIAL
    /// instead of claiming a complete enumeration.
    fn record_directory_failure(
        &self,
        _task: &ScanDirectoryTask,
        _error: &RemoteScanError,
    ) -> Result<(), RemoteScanError> {
        Ok(())
    }
    /// The scanner is about to continue the persisted frontier of a restarted
    /// logical scan.  The sink re-tags persisted tasks (which carry the
    /// previous epoch) to the current one without rewriting page data.
    fn bind_resumed_epoch(&self, _session_epoch: &str) -> Result<(), RemoteScanError> {
        Ok(())
    }
    /// A directory's pages were all committed in this epoch (or an earlier
    /// one) and the directory card itself must be committed; the engine has
    /// already staged every entry.
    fn resolve_task_path(&self, _task: &ScanDirectoryTask) -> Result<String, RemoteScanError> {
        Ok(_task.logical_path.clone())
    }
    /// Entries already staged for `path` in the current logical scan (used
    /// to carry earlier pages of a cursor task into the resumed attempt).
    fn staged_entries(&self, _path: &str) -> Result<Option<Vec<RemoteEntry>>, RemoteScanError> {
        Ok(None)
    }
    /// Whether the sink persists pages incrementally as they arrive, so the
    /// engine must not hold a whole directory's entries in memory.  Only the
    /// SQLite sink opts in; recording sinks in tests keep the legacy
    /// accumulate-then-stage contract.
    fn commits_pages_incrementally(&self) -> bool {
        false
    }
    /// Persist ONE fetched page of a directory incrementally (bounded memory:
    /// the page is folded into durable staging and its cursor advanced in a
    /// single transaction, and `entries` is the page's own normalized entries
    /// only — never the accumulated directory).  `directory_complete` is true
    /// only for the page that ended the directory.  The default refuses so
    /// that a sink which does not opt in never silently drops entries.
    fn stage_listing_page(
        &self,
        _page: &CommittedDirectory,
        _next_cursor: Option<&str>,
        _force_recheck: bool,
    ) -> Result<Option<StagedDirectorySummary>, RemoteScanError> {
        Err(RemoteScanError::Unsupported)
    }
    /// Drop a stale spilled copy of a directory whose live task is owned by
    /// the in-memory queue.
    fn clear_resumed_directory(
        &self,
        _source_id: &str,
        _generation: i64,
        _logical_path: &str,
    ) -> Result<(), RemoteScanError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
#[flutter_rust_bridge::frb(ignore)]
pub struct CancellationToken(Arc<(Mutex<bool>, Condvar)>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0 .0.lock().unwrap()
    }
    fn wait_or_cancel(&self, delay: Duration) -> bool {
        let cancelled = self.0 .0.lock().unwrap();
        if *cancelled {
            return true;
        }
        *self.0 .1.wait_timeout(cancelled, delay).unwrap().0
    }
}

#[derive(Debug, Clone, Copy)]
#[flutter_rust_bridge::frb(ignore)]
pub struct RetryPolicy {
    max_retries: usize,
    base_delay: Duration,
    max_delay: Duration,
}

impl RetryPolicy {
    pub fn new(max_retries: usize, base_delay: Duration, max_delay: Duration) -> Self {
        Self {
            max_retries,
            base_delay,
            max_delay,
        }
    }

    /// A provider- or policy-derived hint for when the paused scan may
    /// continue without waiting for a user action.
    fn retry_after_hint(&self, error: &RemoteScanError) -> Option<u64> {
        match error {
            RemoteScanError::RateLimited { retry_after_ms } => {
                // Pass the provider's own window verbatim; cap only absurd
                // values (one hour) so a bad header cannot freeze a scan.
                Some((*retry_after_ms).unwrap_or(DEFAULT_RETRY_HINT_MS).min(3_600_000))
            }
            RemoteScanError::TransientNetwork(_) => Some(DEFAULT_RETRY_HINT_MS),
            RemoteScanError::Unauthorized => Some(USER_ACTION_RETRY_HINT_MS),
            _ => None,
        }
    }

    fn retry_delay(&self, error: &RemoteScanError, attempt: usize) -> Option<Duration> {
        if attempt >= self.max_retries {
            return None;
        }
        let exponential = self
            .base_delay
            .saturating_mul(1u32.checked_shl(attempt as u32).unwrap_or(u32::MAX));
        let bounded = exponential.min(self.max_delay);
        match error {
            RemoteScanError::RateLimited { retry_after_ms: Some(hint) } => {
                Some(Duration::from_millis(*hint).min(self.max_delay))
            }
            RemoteScanError::RateLimited { retry_after_ms: None } => Some(bounded),
            RemoteScanError::TransientNetwork(_) => Some(bounded),
            _ => None,
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::new(3, Duration::from_millis(250), Duration::from_secs(8))
    }
}

struct TaskQueue {
    capacity: usize,
    pending: VecDeque<ScanDirectoryTask>,
    keys: HashSet<ScanDirectoryTask>,
}

#[flutter_rust_bridge::frb(ignore)]
pub struct RemoteScanEngine {
    adapter: Arc<dyn RemoteProviderAdapter>,
    sink: Arc<dyn ScanCommitSink>,
    directories: Mutex<TaskQueue>,
    cover_keys: Mutex<HashSet<CoverTask>>,
    retry: RetryPolicy,
    token: CancellationToken,
    active_scan: Mutex<Option<(String, i64)>>,
    /// Pages processed per directory attempt before the cursor is handed
    /// back to the durable frontier (commit boundary).
    pages_per_pass: usize,
    /// Present when this engine continues a previously persisted frontier.
    /// `bind_resumed_epoch` re-tags spilled tasks to the new fencing epoch
    /// before the first one is pulled.
    resumed: Mutex<Option<String>>,
    /// Tasks seeded by the caller that are not in the in-memory queue yet
    /// (they are drained after the in-memory queue and the spilled frontier).
    resume_tasks: Mutex<VecDeque<ScanDirectoryTask>>,
}

/// One directory listing fetched page by page.  `entries` are de-duplicated
/// by logical path in arrival order; `pages`/`overlap` are progress evidence
/// only and never a completeness proof on their own.
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone)]
pub struct FetchedListing {
    pub entries: Vec<RemoteEntry>,
    pub pages: usize,
    pub overlap: bool,
    pub completion_verified: bool,
    /// Cursor to continue from when the page budget of this attempt ran out
    /// before the directory ended (`None` when the directory completed).
    pub next_cursor: Option<String>,
    /// Pages already recorded by earlier epochs of this logical scan.
    pub resumed_pages: u32,
    /// True when every page was already persisted incrementally by the sink
    /// (`stage_listing_page`): the final-page summary carries accumulated
    /// significant entries/fingerprint/kind, and `run_next_internal` must
    /// not stage the directory again as one whole blob.
    pub pages_staged: bool,
    /// Present on completion of an incrementally staged directory.
    pub staged_summary: Option<StagedDirectorySummary>,
}

impl RemoteScanEngine {
    pub fn new<A, S>(
        adapter: Arc<A>,
        sink: Arc<S>,
        directory_capacity: usize,
        cover_capacity: usize,
        retry: RetryPolicy,
    ) -> Self
    where
        A: RemoteProviderAdapter + 'static,
        S: ScanCommitSink + 'static,
    {
        Self::with_token(
            adapter,
            sink,
            directory_capacity,
            cover_capacity,
            retry,
            CancellationToken::new(),
        )
    }

    pub fn with_token<A, S>(
        adapter: Arc<A>,
        sink: Arc<S>,
        directory_capacity: usize,
        cover_capacity: usize,
        retry: RetryPolicy,
        token: CancellationToken,
    ) -> Self
    where
        A: RemoteProviderAdapter + 'static,
        S: ScanCommitSink + 'static,
    {
        Self::from_dyn(
            adapter,
            sink,
            directory_capacity,
            cover_capacity,
            retry,
            token,
        )
    }

    pub fn from_dyn(
        adapter: Arc<dyn RemoteProviderAdapter>,
        sink: Arc<dyn ScanCommitSink>,
        directory_capacity: usize,
        _cover_capacity: usize,
        retry: RetryPolicy,
        token: CancellationToken,
    ) -> Self {
        Self {
            adapter,
            sink,
            directories: Mutex::new(TaskQueue {
                capacity: directory_capacity.max(1),
                pending: VecDeque::new(),
                keys: HashSet::new(),
            }),
            cover_keys: Mutex::new(HashSet::new()),
            retry,
            token,
            active_scan: Mutex::new(None),
            pages_per_pass: DEFAULT_PAGES_PER_PASS,
            resumed: Mutex::new(None),
            resume_tasks: Mutex::new(VecDeque::new()),
        }
    }

    /// Seed tasks that will be processed once the in-memory queue and the
    /// spilled frontier are empty (used when a restarted pass rebuilds the
    /// frontier from staged listings).
    pub fn seed_resume_tasks(&self, tasks: Vec<ScanDirectoryTask>) {
        let mut queue = self.resume_tasks.lock().unwrap();
        for task in tasks {
            if !queue.contains(&task) {
                queue.push_back(task);
            }
        }
        if let Some(first) = queue.front() {
            *self.active_scan.lock().unwrap() =
                Some((first.source_id.clone(), first.generation));
        }
    }

    /// Activate the durable pending frontier for this scan generation even
    /// when there are no in-memory/resume tasks.  `run_next` only claims
    /// spilled pending rows while an active scan is registered; rebuilding
    /// an engine for a retry pass (or restoring only pending rows after a
    /// crash) must not leave that slot empty or the worker would spin forever
    /// without ever consuming the durable queue.
    pub fn activate_frontier(&self, source_id: impl Into<String>, generation: i64) {
        *self.active_scan.lock().unwrap() = Some((source_id.into(), generation));
    }

    pub fn with_pages_per_pass(mut self, pages: usize) -> Self {
        self.pages_per_pass = pages.max(1);
        self
    }

    /// Continue a previously persisted directory frontier after a restart
    /// with a fresh fencing epoch.  Page data staged by earlier epochs stays
    /// where it is; only the task queue is re-tagged (in the sink) to the
    /// current epoch before the first task is pulled.
    pub fn mark_resumed_epoch(&self, session_epoch: &str) {
        *self.resumed.lock().unwrap() = Some(session_epoch.to_string());
    }

    fn ensure_resumed_bound(&self) -> Result<(), RemoteScanError> {
        let epoch = self.resumed.lock().unwrap().take();
        if let Some(epoch) = epoch {
            self.sink.bind_resumed_epoch(&epoch)?;
        }
        Ok(())
    }

    /// Bind the resumed epoch without consuming a task (for a pass whose
    /// frontier is rebuilt from the pending table / staged children rather
    /// than from an in-memory queue).
    pub fn bind_resumed_epoch_if_any(&self) -> Result<(), RemoteScanError> {
        self.ensure_resumed_bound()
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn enqueue_directory(&self, task: ScanDirectoryTask) -> Result<bool, RemoteScanError> {
        let mut queue = self.directories.lock().unwrap();
        if queue.keys.contains(&task) {
            return Ok(false);
        }
        if queue.pending.len() >= queue.capacity {
            drop(queue);
            self.sink.spill_directory(task)?;
            return Ok(true);
        }
        *self.active_scan.lock().unwrap() = Some((task.source_id.clone(), task.generation));
        queue.keys.insert(task.clone());
        // Breadth-first: finish shallow directories across the source before
        // diving deep into one branch, so the first usable books appear as
        // early as possible during an initial scan.
        queue.pending.push_back(task);
        Ok(true)
    }

    pub fn has_pending(&self) -> bool {
        !self.directories.lock().unwrap().pending.is_empty()
    }

    pub fn run_next(&self) -> Result<bool, RemoteScanError> {
        self.run_next_internal(None)
    }

    /// Process one queued directory using a listing already fetched by the
    /// browser. This is intentionally one-shot: callers pass the seed only
    /// for the initial root task, then continue with [`Self::run_next`].
    pub fn run_next_with_initial_entries(
        &self,
        initial_entries: Vec<RemoteEntry>,
    ) -> Result<bool, RemoteScanError> {
        self.run_next_internal(Some(initial_entries))
    }

    fn run_next_internal(
        &self,
        initial_entries: Option<Vec<RemoteEntry>>,
    ) -> Result<bool, RemoteScanError> {
        if self.token.is_cancelled() {
            return Err(RemoteScanError::Cancelled);
        }
        self.ensure_resumed_bound()?;
        // ③ 给前台让路（2026-09-22 用户反馈"点进云端书源要加载一会儿"）：
        // 扫描的目录发现本来就跑在最低优先级（`RequestPriority::Scan`）✓，但每个目录仍会
        // 连续占用 provider 连接与磁盘 ✗。这里在**每处理一个目录之前**检查前台读空闲时长：
        // 若用户刚刚还在阅读/浏览，就短暂让出，避免与前台请求抢同一连接。
        // 上限 250ms，且仅在"确实刚刚有前台活动"时触发 ⇒ 空闲时扫描速度不受影响。
        if let Some(idle_ms) = crate::reader::foreground_read_idle_ms() {
            const YIELD_WINDOW_MS: i64 = 1_200;
            if idle_ms >= 0 && idle_ms < YIELD_WINDOW_MS {
                let wait = (YIELD_WINDOW_MS - idle_ms).min(250) as u64;
                std::thread::sleep(std::time::Duration::from_millis(wait));
            }
        }
        let mut task = {
            let mut queue = self.directories.lock().unwrap();
            let popped = queue.pending.pop_front();
            if let Some(t) = popped.as_ref() {
                queue.keys.remove(t);
            }
            popped
        };
        if task.is_none() {
            let active = self.active_scan.lock().unwrap().clone();
            if let Some((source_id, generation)) = active {
                task = self.sink.take_spilled_directory(&source_id, generation)?;
            }
            if task.is_none() {
                task = self.resume_tasks.lock().unwrap().pop_front();
            }
        }
        let Some(task) = task else {
            self.sink.on_frontier_drained(None, true, 0)?;
            return Ok(false);
        };
        // The in-memory queue owns the live copy of a cursor task; drop any
        // stale spilled duplication for the same directory (crash record)
        // only when the task actually carries a cursor.  A plain directory
        // task that is also present in the spill table (e.g. a child spilled
        // by the queue overflow) must stay there until claimed.
        if task.cursor.is_some() {
            self.sink.clear_resumed_directory(&task.source_id, task.generation, &task.logical_path)?;
        }
        let generation = task.copy_generation.unwrap_or(task.generation);
        let governor = blocking_request_governor();
        let _permit = governor
            .acquire(RequestPriority::Scan)
            .map_err(|_| RemoteScanError::Provider("request_queue_full".into()))?;
        // 目录发现标注 Scan（最低优先级），保证它不会与当前阅读页抢许可。
        let fetched =
            crate::source::gate::with_priority(RequestPriority::Scan, || match initial_entries {
                Some(entries) => self.normalize_entries(entries).map(|entries| {
                    let completion_verified = self
                        .adapter
                        .listing_guarantee(&task.logical_path)
                        == ScanListingGuarantee::Authoritative;
                    FetchedListing {
                        entries,
                        pages: 1,
                        overlap: false,
                        completion_verified,
                        next_cursor: None,
                        resumed_pages: 0,
                        pages_staged: false,
                        staged_summary: None,
                    }
                }),
                None => {
                    let provider_path = self.sink.resolve_task_path(&task)?;
                    self.list_pages(&task, &provider_path, task.cursor.as_deref(), task.resumed_pages)
                }
            });
        let fetched = match fetched {
            Ok(fetched) => fetched,
            Err(error) => {
                // The task was popped from the in-memory queue.  Hand it back
                // to the durable frontier ONLY when the scan will try this
                // directory again (retryable / auth pause).  A permanent,
                // directory-scoped failure must NOT be claimable again: the
                // durable frontier (`remote_scan_pending`) is the worker's
                // pass queue, and re-spilling a directory that was just
                // marked permanently failed makes the worker re-list it in
                // every pass forever (observed: 10-second retry bursts of
                // 5791→5839 attempts on a 100k-entry directory that trips
                // MAX_DIRECTORY_ENTRIES).
                if matches!(error, RemoteScanError::Cancelled) {
                    return Err(error);
                }
                let class = classify_directory_failure(&error);
                let directory_scoped = is_directory_scoped_failure(&error);
                if class == DirectoryFailureClass::Permanent && !directory_scoped {
                    // Generic storage/provider failures are NOT directory
                    // failures: propagate untouched and preserve every
                    // durable page/progress/preview row for recovery.
                    return Err(error);
                }
                if class != DirectoryFailureClass::Permanent {
                    let _ = self.sink.spill_directory(task.clone());
                }
                // Only retryable/auth pauses or proven directory-scoped
                // permanent failures reach the sink failure recorder.
                self.sink.record_directory_failure(&task, &error)?;
                if class == DirectoryFailureClass::Retryable {
                    let retry_in_ms = self
                        .retry
                        .retry_after_hint(&error)
                        .unwrap_or(DEFAULT_RETRY_HINT_MS);
                    // The durable state machine has been moved to
                    // WAITING_RETRY (with `not_before`) by the sink; the
                    // typed error still propagates to the caller.
                    self.sink
                        .on_frontier_drained(Some(retry_in_ms), false, 0)?;
                    return Err(error);
                }
                if class == DirectoryFailureClass::AuthPaused {
                    // 401: pause the whole scan for this account instead of
                    // failing every remaining directory one by one.  The task
                    // is already handed back to the durable frontier.
                    self.sink
                        .on_frontier_drained(Some(USER_ACTION_RETRY_HINT_MS), false, 0)?;
                    return Err(error);
                }
                // Directory-scoped permanent failures (403 on this folder, 404,
                // malformed response, protocol status): recorded against this
                // directory (PARTIAL) and the walk of other directories
                // continues.  Other permanent classes (unsupported, provider
                // error, storage) stay typed failures for the caller.
                let directory_scoped = matches!(
                    error,
                    RemoteScanError::DirectoryForbidden
                        | RemoteScanError::Forbidden
                        | RemoteScanError::NotFound
                        | RemoteScanError::MalformedResponse(_)
                        | RemoteScanError::HttpStatus { .. }
                );
                if directory_scoped {
                    return Ok(true);
                }
                return Err(error);
            }
        };
        if self.token.is_cancelled() {
            return Err(RemoteScanError::Cancelled);
        }
        if fetched.next_cursor.is_some() && fetched.pages_staged {
            // Incremental staging already persisted every page (including the
            // partial snapshot) and advanced the cursor task; hand the same
            // directory back to the in-memory queue for the next time slice.
            let resumable = task.clone().with_cursor(
                fetched.next_cursor.clone(),
                fetched.resumed_pages.saturating_add(fetched.pages as u32),
            );
            {
                let mut queue = self.directories.lock().unwrap();
                queue.keys.insert(resumable.clone());
                queue.pending.push_front(resumable);
            }
            self.sink.on_frontier_drained(None, false, 0)?;
            return Ok(true);
        }
        if fetched.next_cursor.is_some() {
            // The per-pass page budget was exhausted before the directory
            // ended.  Stage what has been observed so far BEFORE handing the
            // cursor task back: earlier pages must exist in the staged
            // snapshot so the resumed pass (which merges by logical path)
            // keeps them.  A crash between this stage and the next pass is
            // safe; the cursor merely re-lists the same pages.
            let partial_entries = fetched.entries.clone();
            let partial_fp = fingerprint(&partial_entries);
            let partial_kind = classify_directory(&partial_entries);
            self.sink.stage_directory(CommittedDirectory {
                source_id: task.source_id.clone(),
                logical_path: task.logical_path.clone(),
                generation,
                session_epoch: task.session_epoch.clone(),
                fingerprint: partial_fp,
                asset_kind: partial_kind,
                entries: partial_entries,
                incremental: task.incremental,
                directory_complete: false,
                completion_verified: false,
                overlap: true,
                force_recheck: task.force_recheck,
            })?;
            let resumable = task.clone().with_cursor(
                fetched.next_cursor.clone(),
                fetched.resumed_pages.saturating_add(fetched.pages as u32),
            );
            // Put the cursor task first in the in-memory queue: the alive
            // scan keeps working this directory immediately.  The durable
            // spill (recorded before the queue) exists for crash/restart; a
            // task that is alive in the queue must not also stay claimable
            // from the pending table, otherwise the next pop would re-list
            // it from the spilled cursor again.  Claiming removes rows from
            // pending, so store the cursor row only as the crash record and
            // let the in-memory copy be the single live owner.
            {
                let mut queue = self.directories.lock().unwrap();
                queue.keys.insert(resumable.clone());
                queue.pending.push_front(resumable);
            }
            self.sink.on_frontier_drained(None, false, 0)?;
            return Ok(true);
        }
        let (entries, directory_fingerprint, directory_kind, changed) = if fetched.pages_staged {
            let summary = fetched.staged_summary.ok_or_else(|| {
                RemoteScanError::MalformedResponse("missing_staged_summary".into())
            })?;
            (
                summary.entries,
                summary.fingerprint,
                summary.asset_kind,
                summary.changed,
            )
        } else {
            let entries = fetched.entries;
            let directory_fingerprint = fingerprint(&entries);
            let directory_kind = classify_directory(&entries);
            self.sink.stage_directory(CommittedDirectory {
                source_id: task.source_id.clone(),
                logical_path: task.logical_path.clone(),
                generation,
                session_epoch: task.session_epoch.clone(),
                fingerprint: directory_fingerprint.clone(),
                asset_kind: directory_kind.clone(),
                entries: entries.clone(),
                incremental: task.incremental,
                directory_complete: true,
                completion_verified: fetched.completion_verified,
                overlap: fetched.overlap,
                force_recheck: task.force_recheck,
            })?;
            let changed = self
                .sink
                .previous_fingerprint(&task.source_id, &task.logical_path)?
                .as_deref()
                != Some(&directory_fingerprint);
            (entries, directory_fingerprint, directory_kind, changed)
        };
        if self.token.is_cancelled() {
            return Err(RemoteScanError::Cancelled);
        }

        for (queue_order, entry) in entries.iter().enumerate() {
            // 自动增量浅扫：父目录指纹没变时不主动下钻（只有 manual / 12h 深扫
            // 会带 force_recheck）。只有目录自身内容变化（changed）才继续向下，
            // 这样打开书源不再因为整树 TTL 到期而重列所有子目录。
            let child_due = if task.incremental && !changed && entry.is_dir {
                task.force_recheck
            } else {
                false
            };
            if entry.is_dir && (!task.incremental || changed || child_due) {
                let child =
                    ScanDirectoryTask::new(&task.source_id, &entry.logical_path, generation)
                        .with_session_epoch(task.session_epoch.clone());
                self.enqueue_directory(if task.incremental {
                    let child = child.incremental();
                    if task.force_recheck {
                        child.force_recheck()
                    } else {
                        child
                    }
                } else {
                    child
                })?;
            } else if entry.asset_kind == RemoteAssetKind::ArchiveFile {
                self.enqueue_cover(CoverTask {
                    source_id: task.source_id.clone(),
                    logical_path: entry.logical_path.clone(),
                    fingerprint: fingerprint(std::slice::from_ref(entry)),
                    profile: "default".into(),
                    generation,
                    session_epoch: task.session_epoch.clone(),
                    queue_order: queue_order as i64,
                })?;
            }
        }
        if directory_kind == RemoteAssetKind::ImageFolder {
            self.enqueue_cover(CoverTask {
                source_id: task.source_id,
                logical_path: task.logical_path,
                fingerprint: directory_fingerprint,
                profile: "default".into(),
                generation,
                session_epoch: task.session_epoch,
                queue_order: 0,
            })?;
        }
        Ok(true)
    }

    fn enqueue_cover(&self, task: CoverTask) -> Result<(), RemoteScanError> {
        let mut keys = self.cover_keys.lock().unwrap();
        if !keys.insert(task.clone()) {
            return Ok(());
        }
        drop(keys);
        let result = self.sink.enqueue_cover(task.clone());
        self.cover_keys.lock().unwrap().remove(&task);
        result
    }

    /// Fetch one directory page by page.  A page cursor is a *progress*
    /// token: providers without a verified snapshot (page numbers, offsets)
    /// may miss items when the remote changes between pages, so the result
    /// is always `completion_verified = false` unless the adapter says its
    /// end-of-directory is authoritative.  Overlap with the page already
    /// staged by an earlier epoch is de-duplicated by logical path.
    fn list_pages(
        &self,
        task: &ScanDirectoryTask,
        provider_path: &str,
        resume_cursor: Option<&str>,
        resumed_pages: u32,
    ) -> Result<FetchedListing, RemoteScanError> {
        let guarantee = self.adapter.listing_guarantee(provider_path);
        let authoritative = guarantee == ScanListingGuarantee::Authoritative;
        let mut cursor: Option<String> = resume_cursor
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let overlap = cursor.is_some();
        let mut seen_cursors = HashSet::new();
        if let Some(first) = cursor.as_ref() {
            seen_cursors.insert(first.clone());
        }
        // Incremental staging: the sink persists each page as it arrives
        // (folded into durable staging + cursor advanced in one transaction),
        // so the engine never holds the accumulated directory in memory.
        // Legacy sinks accumulate pages in `entries` and stage once.
        let incremental = self.sink.commits_pages_incrementally();
        let mut entries: Vec<RemoteEntry> = Vec::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        let mut pages = 0usize;
        // Same-page guard (identical page digest + identical next cursor
        // twice in a row) independent of how many pages came before.  The
        // digest is computed from the RAW page (identical index pages are
        // NOT dropped as duplicates: callers/adapters rely on every observed
        // entry being reported once with its own identity), so a provider
        // that ignores the cursor and repeats the same page forever is still
        // detected even without the accumulated list.
        let mut previous_page: Option<(Option<String>, String)> = None;
        // Legacy sinks seed the accumulated entries from the staged snapshot
        // of this directory (same logical scan).  The incremental sink has
        // already folded earlier pages into durable staging itself.
        if overlap && !incremental {
            if let Some(prefix) = self.sink.staged_entries(provider_path)? {
                for entry in self.normalize_entries(prefix)? {
                    if seen_paths.insert(entry.logical_path.clone()) {
                        entries.push(entry);
                    }
                }
            }
        }
        // With incremental staging the sink persists every page as it
        // arrives and returns the accumulated significant entries
        // (dirs/archives/images across ALL pages) in its final-page summary.
        // Earlier passes therefore never drop child directories or cover
        // work, and plain files are never retained by the engine.
        let mut completed_summary: Option<StagedDirectorySummary> = None;
        let mut directory_kind = RemoteAssetKind::PlainDir;
        loop {
            if pages >= self.pages_per_pass {
                // Every fetched page in this attempt was already committed
                // atomically (including its cursor); do not re-stage a
                // synthetic partial page here.
                return Ok(FetchedListing {
                    entries,
                    pages,
                    overlap,
                    completion_verified: false,
                    next_cursor: cursor,
                    resumed_pages,
                    pages_staged: incremental,
                    staged_summary: None,
                });
            }
            let mut attempt = 0;
            let (page, next) = loop {
                if self.token.is_cancelled() {
                    return Err(RemoteScanError::Cancelled);
                }
                self.wait_for_source_turn(provider_path)?;
                let native_supported = self.adapter.supports_list_pages();
                let response = if native_supported {
                    self.adapter.list_page(provider_path, cursor.as_deref())
                } else {
                    self.adapter.list(provider_path, cursor.as_deref())
                };
                match response {
                    Ok(page) => break page,
                    Err(error) => match self.retry.retry_delay(&error, attempt) {
                        Some(delay) => {
                            attempt += 1;
                            if self.token.wait_or_cancel(delay) {
                                return Err(RemoteScanError::Cancelled);
                            }
                        }
                        None => return Err(error),
                    },
                }
            };
            pages += 1;
            // A single response is still bounded; the directory total is not.
            if page.len() > MAX_DIRECTORY_ENTRIES {
                return Err(RemoteScanError::MalformedResponse(
                    "directory_entry_limit".into(),
                ));
            }
            let page_digest = fingerprint(&page);
            let normalized = self.normalize_page_entries(page)?;
            if normalized.is_empty() && next.is_some() {
                // An empty page that claims more pages follow: never spin on it.
                return Err(RemoteScanError::MalformedResponse(
                    "pagination_empty_page".into(),
                ));
            }
            if incremental {
                // Every normalized entry of the page is passed on (duplicates
                // within a page are NOT filtered here — a provider that
                // repeats the same page forever must be detected by the
                // same-page guard, not silently dropped).  The sink folds
                // duplicates by logical path when merging into staging.
                let fresh: Vec<RemoteEntry> = normalized;
                for entry in &fresh {
                    merge_directory_kind(&mut directory_kind, &entry.asset_kind);
                }
                let complete = next.is_none();
                // Persist this page now: fold into durable page staging,
                // advance the persisted cursor and append preview in ONE
                // fenced transaction inside the sink.
                let summary = self.sink.stage_listing_page(
                    &CommittedDirectory {
                        source_id: task.source_id.clone(),
                        logical_path: task.logical_path.clone(),
                        generation: task.copy_generation.unwrap_or(task.generation),
                        session_epoch: task.session_epoch.clone(),
                        fingerprint: page_digest.clone(),
                        asset_kind: directory_kind.clone(),
                        entries: fresh,
                        incremental: task.incremental,
                        directory_complete: complete,
                        completion_verified: complete && authoritative,
                        overlap: overlap || pages > 1,
                        force_recheck: task.force_recheck,
                    },
                    next.as_deref(),
                    task.force_recheck,
                )?;
                if complete {
                    completed_summary = summary;
                }
                if self.token.is_cancelled() {
                    return Err(RemoteScanError::Cancelled);
                }
            } else {
                for entry in normalized {
                    if seen_paths.insert(entry.logical_path.clone()) {
                        entries.push(entry);
                    }
                }
                if entries.len() > MAX_DIRECTORY_ENTRIES {
                    return Err(RemoteScanError::MalformedResponse(
                        "directory_entry_limit".into(),
                    ));
                }
            }
            // Guard against a provider that ignores the cursor and repeats
            // the same page forever: identical page content + identical next
            // twice in a row.
            let guard = (next.clone(), page_digest);
            if previous_page.as_ref() == Some(&guard) {
                return Err(RemoteScanError::MalformedResponse(
                    "pagination_no_progress".into(),
                ));
            }
            previous_page = Some(guard);
            match next {
                None => {
                    if incremental {
                        return Ok(FetchedListing {
                            entries: Vec::new(),
                            pages,
                            overlap,
                            completion_verified: authoritative,
                            next_cursor: None,
                            resumed_pages,
                            pages_staged: true,
                            staged_summary: completed_summary,
                        });
                    }
                    let final_entries = entries.clone();
                    return Ok(FetchedListing {
                        entries: final_entries,
                        pages,
                        overlap,
                        completion_verified: authoritative,
                        next_cursor: None,
                        resumed_pages,
                        pages_staged: false,
                        staged_summary: None,
                    });
                }
                Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
                Some(_) => {
                    return Err(RemoteScanError::MalformedResponse(
                        "pagination_cursor_cycle".into(),
                    ))
                }
            }
        }
    }

    fn normalize_entries(
        &self,
        entries: Vec<RemoteEntry>,
    ) -> Result<Vec<RemoteEntry>, RemoteScanError> {
        let mut normalized = Vec::new();
        for mut entry in entries {
            if is_ignored_name(&entry.name) {
                continue;
            }
            entry.logical_path = self.adapter.normalize_path(&entry.logical_path);
            entry.asset_kind = classify(&entry.name, entry.is_dir);
            normalized.push(entry);
            if normalized.len() > MAX_DIRECTORY_ENTRIES {
                return Err(RemoteScanError::MalformedResponse(
                    "directory_entry_limit".into(),
                ));
            }
        }
        Ok(normalized)
    }

    /// Like `normalize_entries` but keeps duplicate logical paths inside one
    /// page: providers may legitimately return two records sharing a path
    /// (different provider ids); the scan reports both — the authoritative
    /// index is keyed by asset identity, and a test adapter that repeats the
    /// same page forever must not be hidden by silent de-duplication.
    fn normalize_page_entries(
        &self,
        entries: Vec<RemoteEntry>,
    ) -> Result<Vec<RemoteEntry>, RemoteScanError> {
        self.normalize_entries(entries)
    }

    fn wait_for_source_turn(&self, source_key: &str) -> Result<(), RemoteScanError> {
        static GATES: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
        let gates = GATES.get_or_init(|| Mutex::new(HashMap::new()));
        let wait = {
            let mut gates = gates.lock().unwrap();
            let now = Instant::now();
            let next = gates.entry(source_key.to_string()).or_insert(now);
            let wait = next.saturating_duration_since(now);
            *next = now.max(*next) + Duration::from_millis(25);
            wait
        };
        if !wait.is_zero() && self.token.wait_or_cancel(wait) {
            return Err(RemoteScanError::Cancelled);
        }
        Ok(())
    }
}
