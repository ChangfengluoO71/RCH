//! P1-F：cover 进度的**语义层**（锁内收集 → 锁外校验 → 回填 + 不变量）。
//!
//! 为什么单独成模块：FRB 只扫描 `crate::api`，把这一层放在 `remote_scan` 下
//! 可以避免为内部辅助类型生成绑定（也符合"api 只做薄表面"的分层）。
//!
//! 锁纪律（本仓冻结规则）：**No file I/O under the database lock**。
//! 因此分两步：
//!   1. `publish_cover_availability_inputs` 在**锁内**只做纯 DB 聚合并把结果带出；
//!   2. `apply_cover_availability` 在**锁已释放后**才做缓存/文件系统校验并回填。

use crate::api::remote_scan::RemoteScanStatusDto;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Ordered by cheapest sufficient standard size. Never upscale or mix decoder versions.
pub(crate) fn larger_profiles(profile: &str) -> &'static [&'static str] {
    match profile {
        "170x240@1" => &["340x480@1", "510x720@1"],
        "340x480@1" => &["510x720@1"],
        _ => &[],
    }
}

/// 锁内收集、锁外校验所需的输入。
#[derive(Default)]
pub(crate) struct CoverAvailabilityInputs {
    /// 当前 generation 内**不同 asset** 的 job 数（latest-per-asset 语义）。
    pub tracked_distinct: u64,
    /// 真实未知 durable state 的数量（不得静默丢弃）。
    pub other_unknown: u64,
    /// 每本漫画的封面身份和原任务状态下标。
    pub candidates: Vec<(String, String, String, String, usize)>,
    /// 已被 `pending_books` 代表的 staged-only 漫画数（P1-D 兼容 fallback）。
    ///
    /// 这些漫画**没有 job 行**，因此也会落入 `no_job`；必须在此扣除，
    /// 否则同一批漫画会被重复计数并破坏不变量。
    pub staged_pending_represented: u64,
}

thread_local! {
    static INPUTS: std::cell::RefCell<CoverAvailabilityInputs> =
        const { std::cell::RefCell::new(CoverAvailabilityInputs {
            tracked_distinct: 0,
            other_unknown: 0,
            candidates: Vec::new(),
            staged_pending_represented: 0,
        }) };
}

/// 锁内调用：把聚合结果交给随后的锁外回填（同一线程同步传递）。
pub(crate) fn publish_cover_availability_inputs(
    tracked_distinct: u64,
    other_unknown: u64,
    candidates: Vec<(String, String, String, String, usize)>,
) {
    INPUTS.with(|slot| {
        *slot.borrow_mut() = CoverAvailabilityInputs {
            tracked_distinct,
            other_unknown,
            candidates,
            staged_pending_represented: 0,
        };
    });
}

/// 锁内调用：记录"已被 pending 代表的 staged-only 漫画数"（P1-D 兼容 fallback）。
///
/// 它必须从 `no_job` 中扣除，否则 staged-only 漫画会被 pending 与 no_job 重复计数。
pub(crate) fn publish_staged_pending_represented(count: u64) {
    INPUTS.with(|slot| {
        slot.borrow_mut().staged_pending_represented = count;
    });
}

/// RG-B 性能修复（方案 B）：`available_books` 的**按 revision 记忆化**。
///
/// 依据 P1 冻结语义：`remote_view_revision` = 原子 durable view change token ⇒
/// **同一 revision 内 ready 集合不变**，因此"存在且非空"的判定结果可在同一 revision 内复用。
/// 键还包含**缓存根**（缓存根变更/清理 ⇒ 立即失效），避免跨根的陈旧命中。
///
/// 已知语义边界（方案 B 的取舍，已记录于报告）：若字节在**无** revision 变化时消失
/// （例如系统清理缓存目录），`available_books` 会保持上次结果，直到
/// ① 下一次 durable cover 变化（revision 前进）或 ② 缓存根变更。
static AVAILABILITY_MEMO: OnceLock<Mutex<HashMap<String, (i64, String, u64, [u64; 8])>>> =
    OnceLock::new();

fn availability_memo() -> &'static Mutex<HashMap<String, (i64, String, u64, [u64; 8])>> {
    AVAILABILITY_MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 锁**外**回填 `available_books` / `waiting_books` / `other_books` 并校验不变量。
///
/// 只读缓存/文件系统：无 DB mutation、无 revision bump、无 wake、无 session/provider。
pub(crate) fn apply_cover_availability(status: &mut RemoteScanStatusDto) {
    let mut inputs = INPUTS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    // 命中条件：同一 source + 同一 revision + 同一缓存根 + 同一 ready 集合签名
    // （浅扫不 bump revision 时，running 的 0 ready 与 terminal 的 ready 集合会
    // 共用 revision；签名变化必须让 memo 失效，否则会出现“可用 0 / 等待 284”）。
    let cache_root = crate::cache::cache_root().to_string_lossy().to_string();
    let revision = status.view_revision;

    inputs.candidates.sort_unstable();
    let candidate_signature = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        inputs.candidates.len().hash(&mut hasher);
        for identity in &inputs.candidates {
            identity.hash(&mut hasher);
        }
        hasher.finish()
    };
    let cached = availability_memo()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&status.source_id).cloned())
        .filter(|(rev, root, sig, _)| {
            *rev == revision && *root == cache_root && *sig == candidate_signature
        })
        .map(|(_, _, _, available)| available);
    let hits = match cached {
        Some(available) => available,
        None => {
            let mut counted = [0_u64; 8];
            for (asset_id, content_revision, selection_revision, profile, bucket) in
                &inputs.candidates
            {
                if matches!(*bucket, 0 | 7)
                    && crate::cache::standard_cover_present(
                        &status.source_id,
                        asset_id,
                        content_revision,
                        selection_revision,
                        profile,
                    )
                    || (!content_revision.is_empty()
                        && ["170x240@1", "340x480@1", "510x720@1"]
                            .iter()
                            .any(|&other| {
                                other != profile
                                    && crate::cache::standard_cover_present(
                                        &status.source_id,
                                        asset_id,
                                        content_revision,
                                        selection_revision,
                                        other,
                                    )
                            }))
                {
                    counted[*bucket] += 1;
                }
            }
            if let Ok(mut guard) = availability_memo().lock() {
                guard.insert(
                    status.source_id.clone(),
                    (revision, cache_root, candidate_signature, counted),
                );
            }
            counted
        }
    };
    status.available_books = hits.iter().sum();
    // Only adjust display categories. Durable jobs keep their original state.
    status.active_books = status.active_books.saturating_sub(hits[1]);
    status.pending_books = status.pending_books.saturating_sub(hits[2]);
    status.retry_books = status.retry_books.saturating_sub(hits[3]);
    status.blocked_books = status.blocked_books.saturating_sub(hits[4]);
    status.unsupported_books = status.unsupported_books.saturating_sub(hits[5]);
    status.failed_books = status.failed_books.saturating_sub(hits[6]);
    // stale ready = 状态为 ready 但字节不可用 ⇒ 归入 waiting（不计入 available）。
    let stale_ready = status.ready_books.saturating_sub(hits[0]);
    // staged-only 漫画已由 `pending_books`（P1-D 兼容 fallback）代表 ⇒ 从 no_job 扣除，
    // 否则同一批漫画会被重复计数。
    let no_job_signed = status.discovered_books as i64
        - inputs.tracked_distinct as i64
        - inputs.staged_pending_represented as i64;
    let mut other = inputs.other_unknown;
    // `tracked > discovered` 在真实数据中是**正常**情况：封面 job 会跨代际、跨列表变更累积
    // （资产被删除/改名/移动后旧 job 行仍留在 `remote_cover_job`），而 `discovered` 只统计
    // **当前**列表 ⇒ tracked 可能远大于 discovered（RG-B 实测 267 > 9）。
    //
    // 因此这里**绝不允许 panic**：P1 曾用 `debug_assert!(false)` 暴露该情况，结果在真实数据上
    // 让 `remote_scan_status` 每次调用都抛 PanicException（经 FRB 变成 Dart 异常），
    // 打断 `restoreStatuses` 与状态面板刷新（errors.log 反复记录；表现：启动卡顿、
    // 面板停在失败态、封面进度不可见）。
    //
    // 现行语义：超出部分**计入 other**（`other_books` 可见地 > 0），no_job 取 0，waiting 不为负。
    let no_job = if no_job_signed < 0 {
        other = other.saturating_add(no_job_signed.unsigned_abs());
        0
    } else {
        no_job_signed as u64
    };
    status.waiting_books = status
        .pending_books
        .saturating_add(status.retry_books)
        .saturating_add(stale_ready)
        .saturating_add(no_job)
        .saturating_sub(hits[7]);
    status.other_books = other;
    // 不变量仅作**诊断输出**：真实数据形状不受我们控制，任何情况下都不得 panic
    // （panic 会经 FRB 变成 Dart 异常并打断状态读取 —— RG-B 已实测该故障模式）。
    #[cfg(debug_assertions)]
    {
        let sum = status.available_books
            + status.waiting_books
            + status.active_books
            + status.failed_books
            + status.unsupported_books
            + status.blocked_books
            + status.other_books;
        if sum != status.discovered_books {
            eprintln!(
                "[cover_progress] invariant mismatch: sum {} != discovered {} (source {})",
                sum, status.discovered_books, status.source_id
            );
        }
    }
}
