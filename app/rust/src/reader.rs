//! 阅读会话:L1 内存缓存 + L2 磁盘缓存 + 后台并行预取。
//!
//! L1(内存 LRU)管"翻页零等待";L2(磁盘)管"重复阅读秒开"——
//! 读过的页字节写盘,下次打开同一本书(尤其 WebDAV)无需重新下载。

use crate::document::Document;
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// L1 内存缓存容量(原始页字节)。
const CACHE_CAP: usize = 24;
/// 预取基础半径（无方向趋势时两侧各 3 页；连续同向时方向侧扩到 4 页）。
const PREFETCH_RADIUS: i64 = 3;
const PREFETCH_AHEAD_STREAK: i64 = 4;
const REQUEST_GOVERNOR_CAPACITY: usize = 3;
const REQUEST_GOVERNOR_QUEUE_CAPACITY: usize = 64;
/// 预取在 plan 之后延迟启动的毫秒数：先让前台目标页真正发出请求。
const PREFETCH_START_DELAY_MS: u64 = 150;
const PREFETCH_DELAY_POLL_MS: u64 = 25;

/// 方向/连续翻页趋势下的预取顺序（正数 = 页面索引增大）。
fn prefetch_offsets(direction: i64, streak: u32) -> Vec<i64> {
    let dir = if direction > 0 { 1 } else if direction < 0 { -1 } else { 0 };
    if dir == 0 || streak == 0 {
        let mut out = Vec::new();
        for d in 1..=PREFETCH_RADIUS {
            out.push(d);
            out.push(-d);
        }
        return out;
    }
    let ahead = if streak >= 2 { PREFETCH_AHEAD_STREAK } else { PREFETCH_RADIUS };
    let behind = if streak >= 2 { 1 } else { 2 };
    let mut out = Vec::new();
    if streak >= 2 {
        for d in 1..=ahead { out.push(dir * d); }
        for d in 1..=behind { out.push(-dir * d); }
    } else {
        out.push(dir);
        out.push(-dir);
        for d in 2..=ahead { out.push(dir * d); }
        for d in 2..=behind { out.push(-dir * d); }
    }
    out
}

/// 最近一次**前台**网络取页的时间戳（毫秒；0 = 从未）。
///
/// 第 79 轮真机结论：手机上门控只有 4 请求/秒、2 并发，几百个后台封面任务会把带宽与
/// CDN 连接吃满，前台翻页只能排在它们中间 ⇒ 表现为"翻页一直转圈"。
/// 后台封面任务据此让路（见 `api::remote_scan::run_remote_cover_worker`）。
static LAST_FOREGROUND_READ_MS: AtomicI64 = AtomicI64::new(0);

fn note_foreground_read() {
    LAST_FOREGROUND_READ_MS.store(crate::db::now_ms(), Ordering::Relaxed);
}

/// 距上一次前台网络取页的毫秒数；从未取过返回 `None`。
pub fn foreground_read_idle_ms() -> Option<i64> {
    match LAST_FOREGROUND_READ_MS.load(Ordering::Relaxed) {
        0 => None,
        last => Some((crate::db::now_ms() - last).max(0)),
    }
}

/// Priority for blocking work that might make a remote document request.
///
/// 唯一定义在 `source::gate`，这里只做再导出：粒度较粗的 governor（跨整段任务）
/// 与粒度较细的 `RateGate`（每次网络请求）必须共用同一个优先级取值，否则外层
/// 优先级无法贯通到底层请求。
///
/// The governor only chooses which queued work may start. Once the permit is
/// held, the underlying synchronous I/O remains non-cancellable.
pub use crate::source::gate::RequestPriority;

/// Fair, bounded coordinator for blocking remote work.
///
/// Background work is limited to `capacity - 1`, reserving one opportunity
/// for a current-page request. FIFO is preserved within each priority class;
/// queued foreground work prevents lower priorities from starting first.
pub struct BlockingRequestGovernor {
    capacity: usize,
    queue_capacity: usize,
    state: Mutex<RequestGovernorState>,
    changed: Condvar,
}

struct RequestGovernorState {
    active_total: usize,
    active_background: usize,
    next_ticket: u64,
    queues: [VecDeque<u64>; 4],
}

/// Held only while the blocking operation has actually started.
pub struct BlockingRequestPermit<'a> {
    governor: &'a BlockingRequestGovernor,
    priority: RequestPriority,
}

impl BlockingRequestGovernor {
    pub fn new(capacity: usize, queue_capacity: usize) -> Self {
        assert!(capacity >= 2, "reserve one foreground opportunity");
        Self {
            capacity,
            queue_capacity,
            state: Mutex::new(RequestGovernorState {
                active_total: 0,
                active_background: 0,
                next_ticket: 0,
                queues: std::array::from_fn(|_| VecDeque::new()),
            }),
            changed: Condvar::new(),
        }
    }

    pub fn acquire(&self, priority: RequestPriority) -> Result<BlockingRequestPermit<'_>> {
        let mut state = self.state.lock().unwrap();
        if state.queues[priority.queue_index()].len() >= self.queue_capacity {
            bail!("blocking request priority queue is full");
        }
        let ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.wrapping_add(1);
        state.queues[priority.queue_index()].push_back(ticket);

        loop {
            if self.can_start(&state, priority, ticket) {
                state.queues[priority.queue_index()].pop_front();
                state.active_total += 1;
                if priority.is_background() {
                    state.active_background += 1;
                }
                return Ok(BlockingRequestPermit {
                    governor: self,
                    priority,
                });
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    fn can_start(
        &self,
        state: &RequestGovernorState,
        priority: RequestPriority,
        ticket: u64,
    ) -> bool {
        if state.queues[priority.queue_index()].front() != Some(&ticket) {
            return false;
        }
        if state.active_total >= self.capacity {
            return false;
        }
        match priority {
            RequestPriority::Foreground => true,
            RequestPriority::Prefetch => {
                state.queues[RequestPriority::Foreground.queue_index()].is_empty()
                    && state.active_background < self.capacity - 1
            }
            RequestPriority::Cover => {
                state.queues[RequestPriority::Foreground.queue_index()].is_empty()
                    && state.queues[RequestPriority::Prefetch.queue_index()].is_empty()
                    && state.active_background < self.capacity - 1
            }
            RequestPriority::Scan => {
                state.queues[RequestPriority::Foreground.queue_index()].is_empty()
                    && state.queues[RequestPriority::Prefetch.queue_index()].is_empty()
                    && state.queues[RequestPriority::Cover.queue_index()].is_empty()
                    && state.active_background < self.capacity - 1
            }
        }
    }

    fn release(&self, priority: RequestPriority) {
        let mut state = self.state.lock().unwrap();
        state.active_total -= 1;
        if priority.is_background() {
            state.active_background -= 1;
        }
        self.changed.notify_all();
    }
}

impl Drop for BlockingRequestPermit<'_> {
    fn drop(&mut self) {
        self.governor.release(self.priority);
    }
}

/// Process-wide governor shared by reader work and safe remote cover reads.
pub fn blocking_request_governor() -> Arc<BlockingRequestGovernor> {
    static GOVERNOR: OnceLock<Arc<BlockingRequestGovernor>> = OnceLock::new();
    GOVERNOR
        .get_or_init(|| {
            Arc::new(BlockingRequestGovernor::new(
                REQUEST_GOVERNOR_CAPACITY,
                REQUEST_GOVERNOR_QUEUE_CAPACITY,
            ))
        })
        .clone()
}

/// 轻量 LRU:容量有限的内存缓存。
type PageCacheKey = (u32, Option<u32>);

struct Lru {
    map: HashMap<PageCacheKey, Arc<Vec<u8>>>,
    order: VecDeque<PageCacheKey>,
    cap: usize,
}

impl Lru {
    fn new(cap: usize) -> Self {
        Lru {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }

    fn get(&mut self, key: &PageCacheKey) -> Option<Arc<Vec<u8>>> {
        if let Some(value) = self.map.get(key) {
            let value = Arc::clone(value);
            self.order.retain(|entry| entry != key);
            self.order.push_front(*key);
            Some(value)
        } else {
            None
        }
    }

    fn insert(&mut self, key: PageCacheKey, value: Arc<Vec<u8>>) {
        if self.map.contains_key(&key) {
            self.order.retain(|entry| entry != &key);
        } else if self.map.len() >= self.cap {
            if let Some(old) = self.order.pop_back() {
                self.map.remove(&old);
            }
        }
        self.order.push_front(key);
        self.map.insert(key, value);
    }
}

const MAX_PAGE_RENDER_WIDTH: u32 = 8192;

fn normalize_target_width(target_width: Option<u32>) -> Option<u32> {
    target_width
        .filter(|width| *width > 0)
        .map(|width| width.min(MAX_PAGE_RENDER_WIDTH))
}

#[derive(Default)]
struct PrefetchPlan {
    generation: u64,
    anchor: Option<u32>,
    direction: i64,
    streak: u32,
    cancel: crate::source::gate::CancelSignal,
}

/// A reading session with width-specific L1/L2 caches and lazy prefetch.
pub struct Reader {
    book: Box<dyn Document>,
    cache: Mutex<Lru>,
    inflight: Mutex<HashSet<PageCacheKey>>,
    prefetch_scheduled: Mutex<HashSet<PageCacheKey>>,
    inflight_done: Condvar,
    prefetch_plan: Mutex<PrefetchPlan>,
    foreground_demand: Mutex<HashSet<PageCacheKey>>,
    disk_dir: PathBuf,
    governor: Arc<BlockingRequestGovernor>,
}

impl Reader {
    /// `cache_ns` is the stable namespace for this book's disk cache.
    pub fn new(book: Box<dyn Document>, cache_ns: &str) -> Self {
        let disk_dir = crate::cache::CacheDir::Page
            .ensure()
            .ok()
            .unwrap_or_else(|| {
                let path = crate::cache::cache_root()
                    .join("cache")
                    .join("page")
                    .join(crate::cache::stable_hash(cache_ns));
                let _ = std::fs::create_dir_all(&path);
                path
            });

        let dir = disk_dir.join(crate::cache::stable_hash(cache_ns));
        let _ = std::fs::create_dir_all(&dir);
        Reader {
            book,
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: dir,
            governor: blocking_request_governor(),
        }
    }

    pub fn page_count(&self) -> u32 {
        self.book.page_count()
    }

    pub fn page_dimensions(&self, index: u32) -> Result<Option<(u32, u32)>> {
        self.book.page_dimensions(index)
    }

    pub fn title(&self) -> String {
        self.book.metadata().title
    }

    /// Read a source page using the historical/default render width.
    pub fn get_page(self: &Arc<Self>, index: u32) -> Result<Arc<Vec<u8>>> {
        self.get_page_with_width(index, None)
    }

    /// 非宽度感知格式（除 PDF 外）把目标宽度归一为 None，共享同一份缓存/磁盘键，
    /// 避免宽页检测的 512 预览与正式宽度重复下载同一页。
    fn cache_width(&self, target_width: Option<u32>) -> Option<u32> {
        let normalized = normalize_target_width(target_width);
        if self.book.uses_render_width() {
            normalized
        } else {
            None
        }
    }

    /// Read a source page using a request-scoped render width.
    pub fn get_page_with_width(
        self: &Arc<Self>,
        index: u32,
        target_width: Option<u32>,
    ) -> Result<Arc<Vec<u8>>> {
        let target_width = self.cache_width(target_width);
        let key = (index, target_width);
        let span = crate::perf::Span::new("reader.get_page")
            .field_u64("index", index as u64)
            .field_u64("target_width", u64::from(target_width.unwrap_or(0)));
        self.record_foreground_navigation(index);
        let cached = { self.cache.lock().unwrap().get(&key) };
        if let Some(bytes) = cached {
            crate::perf::bump(crate::perf::Counter::PageMemoryHits);
            span.field_str("source", "l1").end();
            self.spawn_prefetch(index, target_width);
            return Ok(bytes);
        }

        self.foreground_demand.lock().unwrap().insert(key);
        let loaded = self.load_or_wait(index, target_width, RequestPriority::Foreground);
        self.foreground_demand.lock().unwrap().remove(&key);
        let bytes = loaded?;
        span.field_str("source", "load").end();
        self.spawn_prefetch(index, target_width);
        Ok(bytes)
    }

    /// 低优先级读取；显式调用（webtoon/Dart 队列）使用。
    pub fn get_page_prefetch(&self, index: u32) -> Result<Arc<Vec<u8>>> {
        self.get_page_prefetch_with_width(index, None)
    }

    /// Low-priority read using a request-scoped render width.
    pub fn get_page_prefetch_with_width(
        &self,
        index: u32,
        target_width: Option<u32>,
    ) -> Result<Arc<Vec<u8>>> {
        let target_width = self.cache_width(target_width);
        let key = (index, target_width);
        let span = crate::perf::Span::new("reader.get_page_prefetch")
            .field_u64("index", index as u64)
            .field_u64("target_width", u64::from(target_width.unwrap_or(0)));
        if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
            crate::perf::bump(crate::perf::Counter::PageMemoryHits);
            span.field_str("source", "l1").end();
            return Ok(bytes);
        }
        let cancel = self.current_prefetch_cancel();
        let bytes = self
            .load_or_wait_guarded_cancellable(
                index,
                target_width,
                RequestPriority::Prefetch,
                None,
                cancel,
            )?
            .ok_or_else(|| anyhow::anyhow!("prefetch superseded"))?;
        span.field_str("source", "load").end();
        Ok(bytes)
    }

    /// 启动时围绕第 0 页做首轮预取。
    pub fn warm_up(self: &Arc<Self>) {
        self.plan_prefetch(0, 0, 0, None);
    }

    /// Dart 在翻页/跳转/滚动时传入方向趋势；立即按方向排队预取邻居。
    pub fn plan_prefetch(
        self: &Arc<Self>,
        anchor: u32,
        direction: i32,
        streak: u32,
        target_width: Option<u32>,
    ) {
        let count = self.page_count();
        if count == 0 || anchor >= count {
            return;
        }
        let width = self.cache_width(target_width);
        let (generation, cancel) = {
            let mut plan = self.prefetch_plan.lock().unwrap();
            plan.cancel.cancel();
            plan.cancel = crate::source::gate::CancelSignal::new();
            plan.generation = plan.generation.wrapping_add(1);
            plan.anchor = Some(anchor);
            plan.direction = if direction > 0 {
                1
            } else if direction < 0 {
                -1
            } else {
                0
            };
            plan.streak = streak.min(5);
            (plan.generation, plan.cancel.clone())
        };
        // 预取不再同步 spawn：给前台目标页 150ms 的起跑窗口；plan 被替换或
        // 前台开始取页时取消等待，避免预取先占住 provider 队列/在途名额。
        let reader = Arc::clone(self);
        std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(PREFETCH_START_DELAY_MS) {
                if cancel.is_cancelled() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(PREFETCH_DELAY_POLL_MS));
            }
            if cancel.is_cancelled() {
                return;
            }
            if !reader.foreground_demand.lock().unwrap().is_empty() {
                return;
            }
            if !reader.prefetch_plan_current(generation, anchor) {
                return;
            }
            reader.spawn_prefetch(anchor, width);
        });
    }

    fn prefetch_plan_current(&self, generation: u64, anchor: u32) -> bool {
        let plan = self.prefetch_plan.lock().unwrap();
        plan.generation == generation && plan.anchor == Some(anchor) && !plan.cancel.is_cancelled()
    }

    fn record_foreground_navigation(&self, index: u32) {
        let mut plan = self.prefetch_plan.lock().unwrap();
        // Dart 已经通过 plan_prefetch 报告了本次锚点/方向；双页/跨页会紧接着读取
        // 相邻页，把相邻页的前台读取视为同一屏，不取消当前预取计划。
        if plan.anchor.is_some_and(|anchor| index.abs_diff(anchor) <= 1) {
            return;
        }
        if let Some(previous) = plan.anchor {
            if previous != index {
                let dir = if index > previous { 1 } else { -1 };
                plan.streak = if plan.direction == dir {
                    plan.streak.saturating_add(1).min(5)
                } else {
                    1
                };
                plan.direction = dir;
            }
        } else {
            plan.direction = 0;
            plan.streak = 0;
        }
        plan.anchor = Some(index);
        plan.cancel.cancel();
        plan.cancel = crate::source::gate::CancelSignal::new();
        plan.generation = plan.generation.wrapping_add(1);
    }

    fn current_prefetch_plan(
        &self,
        anchor: u32,
    ) -> Option<(u64, i64, u32, crate::source::gate::CancelSignal)> {
        let plan = self.prefetch_plan.lock().unwrap();
        if plan.anchor == Some(anchor) && !plan.cancel.is_cancelled() {
            Some((plan.generation, plan.direction, plan.streak, plan.cancel.clone()))
        } else {
            None
        }
    }

    fn prefetch_is_current(
        &self,
        generation: u64,
        anchor: u32,
        key: &PageCacheKey,
    ) -> bool {
        let plan_current = {
            let plan = self.prefetch_plan.lock().unwrap();
            plan.generation == generation
                && plan.anchor == Some(anchor)
                && !plan.cancel.is_cancelled()
        };
        plan_current && !self.foreground_demand.lock().unwrap().contains(key)
    }

    /// 供 Dart 显式预取携带当前 plan 的取消令牌；没有 plan 时不取消。
    fn current_prefetch_cancel(&self) -> Option<crate::source::gate::CancelSignal> {
        let plan = self.prefetch_plan.lock().unwrap();
        if plan.anchor.is_some() && !plan.cancel.is_cancelled() {
            Some(plan.cancel.clone())
        } else {
            None
        }
    }

    fn load_or_wait(
        &self,
        index: u32,
        target_width: Option<u32>,
        priority: RequestPriority,
    ) -> Result<Arc<Vec<u8>>> {
        self.load_or_wait_guarded(index, target_width, priority, None)?
            .ok_or_else(|| anyhow::anyhow!("page load cancelled"))
    }

    /// `prefetch_guard = Some((generation, anchor))` 时：过期/被前台需要的预取在
    /// 进入网络（governor 许可前后）直接放弃，不占用前台目标和 provider 队列。
    fn load_or_wait_guarded(
        &self,
        index: u32,
        target_width: Option<u32>,
        priority: RequestPriority,
        prefetch_guard: Option<(u64, u32)>,
    ) -> Result<Option<Arc<Vec<u8>>>> {
        self.load_or_wait_guarded_cancellable(index, target_width, priority, prefetch_guard, None)
    }

    fn load_or_wait_guarded_cancellable(
        &self,
        index: u32,
        target_width: Option<u32>,
        priority: RequestPriority,
        prefetch_guard: Option<(u64, u32)>,
        cancel: Option<crate::source::gate::CancelSignal>,
    ) -> Result<Option<Arc<Vec<u8>>>> {
        let target_width = self.cache_width(target_width);
        let key = (index, target_width);
        let guard_current = |key: &PageCacheKey| -> bool {
            if cancel.as_ref().is_some_and(|signal| signal.is_cancelled()) {
                return false;
            }
            match prefetch_guard {
                Some((generation, anchor)) => self.prefetch_is_current(generation, anchor, key),
                None => true,
            }
        };
        loop {
            if !guard_current(&key) {
                return Ok(None);
            }
            let mut inflight = self.inflight.lock().unwrap();
            if prefetch_guard.is_some() && inflight.contains(&key) {
                // 别的请求已经在取这一页（前台或预取），预取无需再占资源等待。
                return Ok(None);
            }
            while inflight.contains(&key) {
                inflight = self.inflight_done.wait(inflight).unwrap();
                if !guard_current(&key) {
                    return Ok(None);
                }
            }
            if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
                return Ok(Some(bytes));
            }
            drop(inflight);

            let disk_enter = Instant::now();
            if let Some(bytes) = self.disk_get(index, target_width) {
                let mut inflight = self.inflight.lock().unwrap();
                while inflight.contains(&key) {
                    if prefetch_guard.is_some() {
                        return Ok(None);
                    }
                    inflight = self.inflight_done.wait(inflight).unwrap();
                    if !guard_current(&key) {
                        return Ok(None);
                    }
                }
                if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
                    return Ok(Some(bytes));
                }
                let bytes = Arc::new(bytes);
                self.cache.lock().unwrap().insert(key, Arc::clone(&bytes));
                crate::perf::bump(crate::perf::Counter::PageLoads);
                crate::perf::bump(crate::perf::Counter::PageDiskHits);
                crate::perf::observe_us(
                    crate::perf::Counter::PageLoadUsTotal,
                    crate::perf::Counter::PageLoadUsMax,
                    disk_enter.elapsed().as_micros() as u64,
                );
                return Ok(Some(bytes));
            }

            let governor_enter = Instant::now();
            let permit = self.governor.acquire(priority)?;
            if !guard_current(&key) {
                drop(permit);
                return Ok(None);
            }
            let mut inflight = self.inflight.lock().unwrap();
            if inflight.contains(&key) {
                drop(inflight);
                drop(permit);
                if prefetch_guard.is_some() {
                    return Ok(None);
                }
                let mut inflight = self.inflight.lock().unwrap();
                while inflight.contains(&key) {
                    inflight = self.inflight_done.wait(inflight).unwrap();
                    if !guard_current(&key) {
                        return Ok(None);
                    }
                }
                continue;
            }
            if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
                return Ok(Some(bytes));
            }

            inflight.insert(key);
            drop(inflight);
            return self
                .load_claimed(
                    index,
                    target_width,
                    key,
                    priority,
                    permit,
                    governor_enter,
                    cancel,
                )
                .map(Some);
        }
    }

    fn load_claimed(
        &self,
        index: u32,
        target_width: Option<u32>,
        key: PageCacheKey,
        priority: RequestPriority,
        _permit: BlockingRequestPermit<'_>,
        governor_enter: Instant,
        cancel: Option<crate::source::gate::CancelSignal>,
    ) -> Result<Arc<Vec<u8>>> {
        use crate::perf::{add, bump, observe_us, Counter};
        let span = crate::perf::Span::new("reader.load_claimed")
            .field_u64("index", index as u64)
            .field_u64("target_width", u64::from(target_width.unwrap_or(0)))
            .field_str("priority", format!("{priority:?}"));
        let mut disk_hit = false;
        let mut governor_wait_us = 0_u64;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(bytes) = self.disk_get(index, target_width) {
                disk_hit = true;
                return Ok(Arc::new(bytes));
            }
            if priority == RequestPriority::Foreground {
                note_foreground_read();
            }
            governor_wait_us = governor_enter.elapsed().as_micros() as u64;
            match cancel.as_ref() {
                Some(signal) => crate::source::gate::with_priority(priority, || {
                    crate::source::gate::with_cancel_signal(signal.clone(), || {
                        self.read_page(index, target_width)
                    })
                }),
                None => crate::source::gate::with_priority(priority, || {
                    self.read_page(index, target_width)
                }),
            }
        }));
        bump(Counter::PageLoads);
        if disk_hit {
            bump(Counter::PageDiskHits);
        }
        observe_us(
            Counter::PageLoadUsTotal,
            Counter::PageLoadUsMax,
            span.elapsed_us(),
        );
        observe_us(
            Counter::GovernorWaitUsTotal,
            Counter::GovernorWaitUsMax,
            governor_wait_us,
        );
        if priority.is_background() {
            add(Counter::GovernorWaitUsTotalBackground, governor_wait_us);
        }
        span.field_u64("disk_hit", u64::from(disk_hit))
            .field_u64("governor_wait_us", governor_wait_us)
            .end();

        match outcome {
            Ok(result) => {
                let mut inflight = self.inflight.lock().unwrap();
                if let Ok(bytes) = &result {
                    self.cache.lock().unwrap().insert(key, Arc::clone(bytes));
                }
                inflight.remove(&key);
                self.inflight_done.notify_all();
                drop(inflight);
                result
            }
            Err(payload) => {
                let mut inflight = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
                inflight.remove(&key);
                self.inflight_done.notify_all();
                drop(inflight);
                std::panic::resume_unwind(payload);
            }
        }
    }

    fn page_disk_path(&self, index: u32, target_width: Option<u32>) -> PathBuf {
        let dir = match self.cache_width(target_width) {
            None => self.disk_dir.clone(),
            Some(width) => self.disk_dir.join(format!("w{width}")),
        };
        dir.join(format!("{index}.bin"))
    }

    fn read_page(&self, index: u32, target_width: Option<u32>) -> Result<Arc<Vec<u8>>> {
        let target_width = self.cache_width(target_width);
        if let Some(bytes) = self.disk_get(index, target_width) {
            return Ok(Arc::new(bytes));
        }
        let bytes = match target_width {
            None => self.book.page_bytes(index)?,
            Some(width) => self.book.page_bytes_for_display(index, width)?,
        };
        self.disk_put(index, target_width, &bytes);
        Ok(Arc::new(bytes))
    }

    fn disk_get(&self, index: u32, target_width: Option<u32>) -> Option<Vec<u8>> {
        std::fs::read(self.page_disk_path(index, target_width)).ok()
    }

    fn disk_put(&self, index: u32, target_width: Option<u32>, data: &[u8]) {
        let path = self.page_disk_path(index, target_width);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, data);
    }

    fn spawn_prefetch(self: &Arc<Self>, index: u32, target_width: Option<u32>) {
        if !self.foreground_demand.lock().unwrap().is_empty() {
            return;
        }
        let Some((generation, direction, streak, cancel)) = self.current_prefetch_plan(index) else {
            return;
        };
        let target_width = self.cache_width(target_width);
        let count = self.page_count() as i64;
        for off in prefetch_offsets(direction, streak) {
            let target = index as i64 + off;
            if target < 0 || target >= count {
                continue;
            }
            let target = target as u32;
            let key = (target, target_width);
            if self.cache.lock().unwrap().get(&key).is_some() {
                continue;
            }
            if !self.prefetch_scheduled.lock().unwrap().insert(key) {
                continue;
            }
            let reader = Arc::clone(self);
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = reader.load_or_wait_guarded_cancellable(
                        target,
                        target_width,
                        RequestPriority::Prefetch,
                        Some((generation, index)),
                        Some(cancel),
                    );
                }));
                reader.prefetch_scheduled.lock().unwrap().remove(&key);
                if let Err(payload) = result {
                    std::panic::resume_unwind(payload);
                }
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocumentMeta;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Condvar,
    };
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn request_priority_contract_keeps_reader_before_prefetch_before_cover() {
        assert!(
            RequestPriority::Foreground.queue_index() < RequestPriority::Prefetch.queue_index()
        );
        assert!(RequestPriority::Prefetch.queue_index() < RequestPriority::Cover.queue_index());
        assert!(RequestPriority::Cover.queue_index() < RequestPriority::Scan.queue_index());
    }

    #[test]
    fn scan_queue_is_bounded_and_keeps_a_foreground_slot_available() {
        let governor = Arc::new(BlockingRequestGovernor::new(2, 1));
        let active_scan = governor.acquire(RequestPriority::Scan).unwrap();
        let (queued_tx, queued_rx) = mpsc::channel();
        let waiting_governor = Arc::clone(&governor);
        let waiting = std::thread::spawn(move || {
            queued_tx.send(()).unwrap();
            let _permit = waiting_governor.acquire(RequestPriority::Scan).unwrap();
        });
        queued_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while governor.state.lock().unwrap().queues[RequestPriority::Scan.queue_index()].is_empty()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "scan waiter did not queue"
            );
            std::thread::yield_now();
        }

        assert!(governor.acquire(RequestPriority::Scan).is_err());
        let foreground = governor.acquire(RequestPriority::Foreground).unwrap();
        drop(foreground);
        drop(active_scan);
        waiting.join().unwrap();
    }

    #[test]
    fn queued_foreground_work_wins_over_prefetch_and_cover_work() {
        let governor = Arc::new(BlockingRequestGovernor::new(2, 8));
        let first_foreground = governor
            .acquire(RequestPriority::Foreground)
            .expect("initial foreground permit");
        let first_cover = governor
            .acquire(RequestPriority::Cover)
            .expect("initial cover permit");
        let (started_tx, started_rx) = mpsc::channel();

        for (name, priority) in [
            ("prefetch", RequestPriority::Prefetch),
            ("cover", RequestPriority::Cover),
            ("foreground", RequestPriority::Foreground),
        ] {
            let governor = Arc::clone(&governor);
            let started_tx = started_tx.clone();
            std::thread::spawn(move || {
                let _permit = governor.acquire(priority).expect("queued permit");
                started_tx.send(name).expect("receiver stays alive");
            });
        }
        drop(started_tx);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while governor
            .state
            .lock()
            .unwrap()
            .queues
            .iter()
            .map(VecDeque::len)
            .sum::<usize>()
            != 3
        {
            assert!(
                std::time::Instant::now() < deadline,
                "all priority waiters should queue before permits are released"
            );
            std::thread::yield_now();
        }

        drop(first_foreground);
        assert_eq!(
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "foreground",
            "a queued current-page request must start before queued prefetch/cover work"
        );
        drop(first_cover);
    }

    struct BlockingDoc {
        page1_calls: Arc<AtomicUsize>,
        page1_started: mpsc::Sender<()>,
        release_page1: Arc<(Mutex<bool>, Condvar)>,
    }

    /// D7（2026-09-21）：显示宽度必须 (a) 真的传给文档的"按显示尺寸渲染"入口，
    /// (b) 让不同宽度的页落在**不同的磁盘目录**（互不污染、也不作废标准档已有缓存）。
    struct WidthDoc {
        widths: Arc<std::sync::Mutex<Vec<Option<u32>>>>,
    }

    impl Document for WidthDoc {
        fn page_count(&self) -> u32 {
            2
        }
        fn page_bytes(&self, index: u32) -> anyhow::Result<Vec<u8>> {
            self.widths.lock().unwrap().push(None);
            Ok(vec![index as u8; 4])
        }
        fn uses_render_width(&self) -> bool {
            true
        }

        fn page_bytes_for_display(
            &self,
            _index: u32,
            target_width: u32,
        ) -> anyhow::Result<Vec<u8>> {
            self.widths.lock().unwrap().push(Some(target_width));
            Ok(vec![target_width as u8; 8])
        }
    }

    #[test]
    fn request_width_partitions_memory_and_disk_caches_and_keeps_legacy_path() {
        let widths = Arc::new(std::sync::Mutex::new(Vec::new()));
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_width_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(WidthDoc {
                widths: Arc::clone(&widths),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(4, 16)),
        });

        let standard = reader.get_page_prefetch(0).unwrap();
        assert_eq!(&**standard, &[0; 4]);
        assert_eq!(widths.lock().unwrap().as_slice(), &[None]);
        assert!(
            disk_dir.join("0.bin").exists(),
            "None keeps the legacy cache path"
        );

        let narrow = reader.get_page_prefetch_with_width(0, Some(1080)).unwrap();
        assert_eq!(&**narrow, &[56; 8]);
        assert!(disk_dir.join("w1080").join("0.bin").exists());

        let wide = reader.get_page_prefetch_with_width(0, Some(1600)).unwrap();
        assert_eq!(&**wide, &[64; 8]);
        assert!(disk_dir.join("w1600").join("0.bin").exists());
        assert_eq!(
            widths.lock().unwrap().as_slice(),
            &[None, Some(1080), Some(1600)],
            "the same source page must be rendered independently at each width"
        );

        *reader.cache.lock().unwrap() = Lru::new(CACHE_CAP);
        assert_eq!(
            &**reader.get_page_prefetch_with_width(0, Some(1080)).unwrap(),
            &[56; 8]
        );
        assert_eq!(
            &**reader.get_page_prefetch_with_width(0, Some(1600)).unwrap(),
            &[64; 8]
        );
        assert_eq!(
            widths.lock().unwrap().as_slice(),
            &[None, Some(1080), Some(1600)]
        );

        std::fs::write(disk_dir.join("1.bin"), [99]).unwrap();
        assert_eq!(&**reader.get_page_prefetch(1).unwrap(), &[99]);
        assert_eq!(
            widths.lock().unwrap().as_slice(),
            &[None, Some(1080), Some(1600)]
        );

        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn foreground_prefetch_keeps_the_requested_render_width() {
        let widths = Arc::new(Mutex::new(Vec::new()));
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_width_prefetch_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(WidthDoc {
                widths: Arc::clone(&widths),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        assert_eq!(
            &**reader.get_page_with_width(0, Some(1080)).unwrap(),
            &[56; 8]
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let requested_widths = widths.lock().unwrap();
            if requested_widths
                .iter()
                .filter(|width| **width == Some(1080))
                .count()
                == 2
            {
                break;
            }
            drop(requested_widths);
            assert!(
                std::time::Instant::now() < deadline,
                "neighbor prefetch should use the foreground request width"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            &**reader.get_page_prefetch_with_width(1, Some(1080)).unwrap(),
            &[56; 8]
        );
        assert_eq!(
            &**reader.get_page_prefetch_with_width(1, Some(1600)).unwrap(),
            &[64; 8]
        );
        assert_eq!(
            widths.lock().unwrap().as_slice(),
            &[Some(1080), Some(1080), Some(1600)]
        );
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    struct BlockingWidthDoc {
        first_width_started: mpsc::Sender<()>,
        release_first_width: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Document for BlockingWidthDoc {
        fn page_count(&self) -> u32 {
            1
        }

        fn metadata(&self) -> DocumentMeta {
            DocumentMeta::default()
        }

        fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
            Ok(vec![0])
        }

        fn uses_render_width(&self) -> bool {
            true
        }

        fn page_bytes_for_display(&self, _index: u32, width: u32) -> Result<Vec<u8>> {
            if width == 1080 {
                let _ = self.first_width_started.send(());
                let (lock, cv) = &*self.release_first_width;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            Ok(vec![width as u8])
        }
    }

    #[test]
    fn concurrent_prefetches_for_same_page_at_different_widths_do_not_coalesce() {
        let (started_tx, started_rx) = mpsc::channel();
        let release_first_width = Arc::new((Mutex::new(false), Condvar::new()));
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_width_inflight_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(BlockingWidthDoc {
                first_width_started: started_tx,
                release_first_width: Arc::clone(&release_first_width),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        let first = {
            let reader = Arc::clone(&reader);
            std::thread::spawn(move || reader.get_page_prefetch_with_width(0, Some(1080)))
        };
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("1080px render should start and block");

        let (second_tx, second_rx) = mpsc::channel();
        let second = {
            let reader = Arc::clone(&reader);
            std::thread::spawn(move || {
                let _ = second_tx.send(reader.get_page_prefetch_with_width(0, Some(1600)));
            })
        };
        let second_finished_before_release = second_rx.recv_timeout(Duration::from_millis(300));

        {
            let (lock, cv) = &*release_first_width;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let first_bytes = first.join().unwrap().unwrap();
        second.join().unwrap();
        let second_bytes = second_finished_before_release
            .expect("1600px request must not wait for the same page at 1080px")
            .unwrap();
        assert_eq!(&*first_bytes, &[56]);
        assert_eq!(&*second_bytes, &[64]);
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn document_without_dimensions_reports_none() {
        assert_eq!(
            BlockingWidthDoc {
                first_width_started: mpsc::channel().0,
                release_first_width: Arc::new((Mutex::new(true), Condvar::new())),
            }
            .page_dimensions(0)
            .unwrap(),
            None
        );
    }

    #[test]
    fn reader_exposes_document_page_dimensions() {
        struct DimensionsDoc;

        impl Document for DimensionsDoc {
            fn page_count(&self) -> u32 {
                1
            }
            fn metadata(&self) -> DocumentMeta {
                DocumentMeta::default()
            }
            fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
                Ok(vec![])
            }
            fn page_dimensions(&self, _index: u32) -> Result<Option<(u32, u32)>> {
                Ok(Some((2400, 1600)))
            }
        }

        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_dimensions_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Reader {
            book: Box::new(DimensionsDoc),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        };

        assert_eq!(reader.page_dimensions(0).unwrap(), Some((2400, 1600)));
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn disk_hit_does_not_wait_for_network_permits() {
        let (started_tx, _) = mpsc::channel();
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_disk_priority_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        std::fs::write(disk_dir.join("0.bin"), [42]).unwrap();
        let governor = Arc::new(BlockingRequestGovernor::new(2, 8));
        let first = governor.acquire(RequestPriority::Foreground).unwrap();
        let second = governor.acquire(RequestPriority::Foreground).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(BlockingDoc {
                page1_calls: Arc::new(AtomicUsize::new(0)),
                page1_started: started_tx,
                release_page1: Arc::new((Mutex::new(true), Condvar::new())),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::clone(&governor),
        });
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            tx.send(reader.load_or_wait(0, None, RequestPriority::Foreground))
                .unwrap()
        });
        let cached = rx.recv_timeout(Duration::from_secs(2));
        // Always release/join before asserting so a failure cannot leak a blocked worker.
        drop(first);
        drop(second);
        handle.join().unwrap();
        std::fs::remove_dir_all(disk_dir).unwrap();
        assert_eq!(
            &**cached.expect("disk hit queued behind network I/O").unwrap(),
            &[42]
        );
    }

    impl Document for BlockingDoc {
        fn page_count(&self) -> u32 {
            4
        }

        fn metadata(&self) -> DocumentMeta {
            DocumentMeta {
                title: "blocking-test".to_string(),
                ..Default::default()
            }
        }

        fn page_bytes(&self, index: u32) -> Result<Vec<u8>> {
            if index == 1 {
                self.page1_calls.fetch_add(1, Ordering::SeqCst);
                let _ = self.page1_started.send(());
                let (lock, cv) = &*self.release_page1;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }
            Ok(vec![index as u8])
        }
    }

    #[test]
    fn foreground_does_not_duplicate_an_inflight_prefetch() {
        let page1_calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let release_page1 = Arc::new((Mutex::new(false), Condvar::new()));
        let doc = BlockingDoc {
            page1_calls: Arc::clone(&page1_calls),
            page1_started: started_tx,
            release_page1: Arc::clone(&release_page1),
        };
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let disk_dir = std::env::temp_dir().join(format!("rch_reader_inflight_{nonce}"));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(doc),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        reader.warm_up();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("warm-up should start page 1 prefetch");

        let foreground = {
            let reader = Arc::clone(&reader);
            std::thread::spawn(move || reader.get_page_with_width(1, None))
        };

        let duplicate_started = started_rx.recv_timeout(Duration::from_millis(150)).is_ok();
        {
            let (lock, cv) = &*release_page1;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }

        let bytes = foreground
            .join()
            .expect("foreground worker should not panic")
            .expect("foreground page load should succeed");
        assert_eq!(&*bytes, &[1]);
        assert!(
            !duplicate_started,
            "foreground load duplicated page 1 while warm-up prefetch was already in flight"
        );
        assert_eq!(page1_calls.load(Ordering::SeqCst), 1);

        let mut inflight = reader.inflight.lock().unwrap();
        while !inflight.is_empty() {
            let (guard, timeout) = reader
                .inflight_done
                .wait_timeout(inflight, Duration::from_secs(2))
                .unwrap();
            inflight = guard;
            assert!(!timeout.timed_out(), "background prefetch should finish");
        }
        drop(inflight);
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn real_foreground_read_waits_for_a_governor_permit() {
        let governor = Arc::new(BlockingRequestGovernor::new(3, 8));
        let held = [
            governor.acquire(RequestPriority::Foreground).unwrap(),
            governor.acquire(RequestPriority::Foreground).unwrap(),
            governor.acquire(RequestPriority::Foreground).unwrap(),
        ];
        let (started_tx, started_rx) = mpsc::channel();
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_foreground_governor_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(NotifyDoc(started_tx)),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::clone(&governor),
        });
        let worker = std::thread::spawn(move || reader.get_page_with_width(0, None));
        assert!(started_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(held);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn real_prefetch_respects_background_reservation() {
        let governor = Arc::new(BlockingRequestGovernor::new(3, 8));
        let scan_a = governor.acquire(RequestPriority::Scan).unwrap();
        let scan_b = governor.acquire(RequestPriority::Scan).unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_governor_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(NotifyDoc(started_tx)),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            disk_dir: disk_dir.clone(),
            governor: Arc::clone(&governor),
        });
        reader.warm_up();
        assert!(started_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(scan_a);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(scan_b);
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    struct NotifyDoc(mpsc::Sender<()>);

    impl Document for NotifyDoc {
        fn page_count(&self) -> u32 {
            2
        }
        fn metadata(&self) -> DocumentMeta {
            DocumentMeta::default()
        }
        fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
            let _ = self.0.send(());
            Ok(vec![1])
        }
    }

    #[test]
    fn prefetch_offsets_follow_user_direction_and_streak() {
        assert_eq!(prefetch_offsets(0, 0), vec![1, -1, 2, -2, 3, -3]);
        assert_eq!(prefetch_offsets(1, 0), vec![1, -1, 2, -2, 3, -3]);
        assert_eq!(prefetch_offsets(1, 1), vec![1, -1, 2, 3, -2]);
        assert_eq!(prefetch_offsets(1, 2), vec![1, 2, 3, 4, -1]);
        assert_eq!(prefetch_offsets(-1, 1), vec![-1, 1, -2, -3, 2]);
        assert_eq!(prefetch_offsets(-1, 2), vec![-1, -2, -3, -4, 1]);
    }

    #[test]
    fn non_width_document_shares_cache_and_disk_across_preview_and_full_width() {
        struct PlainWidthDoc {
            calls: Arc<AtomicUsize>,
        }
        impl Document for PlainWidthDoc {
            fn page_count(&self) -> u32 {
                1
            }
            fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![7; 4])
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_plain_width_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(PlainWidthDoc {
                calls: Arc::clone(&calls),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        let preview = reader.get_page_prefetch_with_width(0, Some(512)).unwrap();
        assert_eq!(&*preview, &[7; 4]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // 512 预览与正式宽度共用 None 键：内存/磁盘都不产生第二份请求或 w512 目录。
        let full = reader.get_page_prefetch_with_width(0, Some(1600)).unwrap();
        assert_eq!(&*full, &[7; 4]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(disk_dir.join("0.bin").exists());
        assert!(!disk_dir.join("w512").exists());
        assert!(!disk_dir.join("w1600").exists());
        let _ = std::fs::remove_dir_all(disk_dir);
    }


    #[test]
    fn stale_or_foreground_demanded_prefetch_does_not_hit_document() {
        struct CountingDoc(Arc<AtomicUsize>);
        impl Document for CountingDoc {
            fn page_count(&self) -> u32 {
                4
            }
            fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(vec![1])
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_prefetch_guard_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(CountingDoc(Arc::clone(&calls))),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            prefetch_plan: Mutex::new(PrefetchPlan {
                generation: 2,
                anchor: Some(0),
                direction: 1,
                streak: 1,
                cancel: crate::source::gate::CancelSignal::new(),
            }),
            foreground_demand: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        // stale generation / anchor
        assert!(reader
            .load_or_wait_guarded(1, None, RequestPriority::Prefetch, Some((1, 0)))
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // current generation but the same page is now demanded by foreground
        reader
            .foreground_demand
            .lock()
            .unwrap()
            .insert((1, None));
        assert!(reader
            .load_or_wait_guarded(1, None, RequestPriority::Prefetch, Some((2, 0)))
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(disk_dir);
    }


    #[test]
    fn adjacent_foreground_pages_keep_prefetch_plan_and_generation() {
        struct DummyDoc;
        impl Document for DummyDoc {
            fn page_count(&self) -> u32 {
                10
            }
            fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
                Ok(vec![1])
            }
        }
        let disk_dir = std::env::temp_dir().join(format!(
            "rch_reader_adjacent_plan_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Reader {
            book: Box::new(DummyDoc),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            prefetch_plan: Mutex::new(PrefetchPlan {
                generation: 7,
                anchor: Some(3),
                direction: 1,
                streak: 2,
                cancel: crate::source::gate::CancelSignal::new(),
            }),
            foreground_demand: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        };

        // 双页/跨页中的相邻页读取不应取消当前规划。
        reader.record_foreground_navigation(4);
        {
            let plan = reader.prefetch_plan.lock().unwrap();
            assert_eq!(plan.generation, 7);
            assert_eq!(plan.anchor, Some(3));
            assert_eq!(plan.streak, 2);
        }

        // 真正超出相邻范围的前台跳转仍更新锚点与 generation。
        reader.record_foreground_navigation(6);
        {
            let plan = reader.prefetch_plan.lock().unwrap();
            assert_eq!(plan.generation, 8);
            assert_eq!(plan.anchor, Some(6));
            assert_eq!(plan.direction, 1);
            assert_eq!(plan.streak, 3);
        }
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn delayed_prefetch_waits_for_foreground_page_to_finish() {
        struct GatedDoc {
            calls: Arc<Mutex<Vec<u32>>>,
            started: mpsc::Sender<()>,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl Document for GatedDoc {
            fn page_count(&self) -> u32 {
                6
            }
            fn page_bytes(&self, index: u32) -> Result<Vec<u8>> {
                self.calls.lock().unwrap().push(index);
                if index == 0 {
                    let _ = self.started.send(());
                    let (lock, cv) = &*self.release;
                    let mut done = lock.lock().unwrap();
                    while !*done {
                        done = cv.wait(done).unwrap();
                    }
                }
                Ok(vec![index as u8; 4])
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let disk_dir = std::env::temp_dir().join(format!("rch_reader_delayed_prefetch_{nonce}"));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(GatedDoc {
                calls: Arc::clone(&calls),
                started: started_tx,
                release: Arc::clone(&release),
            }),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });

        reader.plan_prefetch(0, 1, 1, None);
        let foreground = {
            let reader = Arc::clone(&reader);
            std::thread::spawn(move || reader.get_page_with_width(0, None))
        };
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        // 延迟预取窗口已过，但前台还在取目标页：邻居此时不得启动。
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(*calls.lock().unwrap(), vec![0]);

        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        foreground.join().unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while calls.lock().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let sequence = calls.lock().unwrap().clone();
        assert_eq!(sequence.first().copied(), Some(0), "sequence={sequence:?}");
        assert!(sequence.len() >= 2, "prefetch should run after foreground completes");
        let _ = std::fs::remove_dir_all(disk_dir);
    }

    #[test]
    fn new_plan_cancels_previous_prefetch_token() {
        struct DummyDoc;
        impl Document for DummyDoc {
            fn page_count(&self) -> u32 {
                4
            }
            fn page_bytes(&self, _index: u32) -> Result<Vec<u8>> {
                Ok(vec![1])
            }
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let disk_dir = std::env::temp_dir().join(format!("rch_reader_plan_cancel_{nonce}"));
        std::fs::create_dir_all(&disk_dir).unwrap();
        let reader = Arc::new(Reader {
            book: Box::new(DummyDoc),
            cache: Mutex::new(Lru::new(CACHE_CAP)),
            inflight: Mutex::new(HashSet::new()),
            prefetch_scheduled: Mutex::new(HashSet::new()),
            inflight_done: Condvar::new(),
            prefetch_plan: Mutex::new(PrefetchPlan::default()),
            foreground_demand: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            governor: Arc::new(BlockingRequestGovernor::new(3, 8)),
        });
        reader.plan_prefetch(0, 1, 1, None);
        let (first_gen, first_cancel) = {
            let plan = reader.prefetch_plan.lock().unwrap();
            (plan.generation, plan.cancel.clone())
        };
        assert!(!first_cancel.is_cancelled());
        reader.plan_prefetch(1, 1, 2, None);
        assert!(first_cancel.is_cancelled());
        assert!(!reader.prefetch_is_current(first_gen, 0, &(1, None)));
        let _ = std::fs::remove_dir_all(disk_dir);
    }

}
