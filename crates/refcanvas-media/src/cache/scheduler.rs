//! 视口优先的后台任务调度器：LIFO 栈 + 优先级 + 队列取消日志。
//!
//! 快速滚动抽屉时，视口内的缩略图请求优先级最高；已经滚出视口的旧 `RequestId`
//! 会被立即取消并写入取消日志，杜绝队列堆积。

use std::collections::HashSet;

use refcanvas_core::{AssetId, RequestId};

/// 请求类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// 缩略图。
    Thumbnail,
    /// 原图。
    Full,
    /// 超大图分块。
    Tile,
}

/// 调度队列中的一条请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledRequest {
    /// 请求关联标识。
    pub req_id: RequestId,
    /// 目标资产。
    pub asset_id: AssetId,
    /// 请求类型。
    pub kind: RequestKind,
    /// 优先级（数值越大越先执行）。
    pub priority: i32,
    /// 入队序号（同优先级按后进先出）。
    pub sequence: u64,
}

/// 取消原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    /// 上层显式取消（`BackendCommand::CancelRequests`）。
    Explicit,
    /// 已滚出视口。
    OutOfViewport,
    /// 同一资产同一类型的重复请求（后到者替换先到者）。
    Duplicate,
}

/// 取消日志记录（用于验证快速滚动时队列确实被取消）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelRecord {
    /// 被取消的请求。
    pub req_id: RequestId,
    /// 关联资产。
    pub asset_id: AssetId,
    /// 取消原因。
    pub reason: CancelReason,
}

/// 调度统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScheduleStats {
    /// 累计入队数。
    pub enqueued: u64,
    /// 累计出队执行数。
    pub dequeued: u64,
    /// 累计取消数。
    pub cancelled: u64,
    /// 当前待执行数。
    pub pending: usize,
}

/// 视口优先调度器（纯 CPU 数据结构，不持有任何线程或 IO）。
#[derive(Debug, Default)]
pub struct ViewportScheduler {
    pending: Vec<ScheduledRequest>,
    sequence: u64,
    cancelled: HashSet<RequestId>,
    cancel_log: Vec<CancelRecord>,
    stats: ScheduleStats,
}

impl ViewportScheduler {
    /// 创建调度器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 入队一条请求；`req_id` 重复或已被取消时返回 `false`。
    pub fn enqueue(
        &mut self,
        req_id: RequestId,
        asset_id: AssetId,
        kind: RequestKind,
        priority: i32,
    ) -> bool {
        if self.cancelled.contains(&req_id) || self.pending.iter().any(|item| item.req_id == req_id)
        {
            return false;
        }
        // 同一资产同一类型的重复请求：后到者替换先到者，避免重复解码。
        if let Some(position) = self
            .pending
            .iter()
            .position(|item| item.asset_id == asset_id && item.kind == kind)
        {
            let stale = self.pending.remove(position);
            self.cancelled.insert(stale.req_id);
            self.cancel_log.push(CancelRecord {
                req_id: stale.req_id,
                asset_id: stale.asset_id,
                reason: CancelReason::Duplicate,
            });
            self.stats.cancelled += 1;
        }
        self.sequence += 1;
        self.pending.push(ScheduledRequest {
            req_id,
            asset_id,
            kind,
            priority,
            sequence: self.sequence,
        });
        self.stats.enqueued += 1;
        self.stats.pending = self.pending.len();
        true
    }

    /// 取出下一条待执行请求：优先级高者优先，同优先级后进先出。
    pub fn pop_next(&mut self) -> Option<ScheduledRequest> {
        let mut best: Option<usize> = None;
        for (index, item) in self.pending.iter().enumerate() {
            let better = match best {
                None => true,
                Some(current) => {
                    let incumbent = &self.pending[current];
                    item.priority > incumbent.priority
                        || (item.priority == incumbent.priority
                            && item.sequence > incumbent.sequence)
                }
            };
            if better {
                best = Some(index);
            }
        }
        let index = best?;
        let item = self.pending.swap_remove(index);
        self.stats.dequeued += 1;
        self.stats.pending = self.pending.len();
        Some(item)
    }

    /// 显式取消一批请求：待执行的直接移除，未入队的也标记为已取消。
    pub fn cancel(&mut self, req_ids: &[RequestId]) -> usize {
        let mut cancelled = 0;
        for req_id in req_ids {
            let before = self.pending.len();
            let mut record = None;
            self.pending.retain(|item| {
                if item.req_id == *req_id {
                    record = Some(item.clone());
                    false
                } else {
                    true
                }
            });
            if self.pending.len() < before {
                cancelled += 1;
            }
            self.cancelled.insert(*req_id);
            if let Some(item) = record {
                self.cancel_log.push(CancelRecord {
                    req_id: *req_id,
                    asset_id: item.asset_id,
                    reason: CancelReason::Explicit,
                });
                self.stats.cancelled += 1;
            }
        }
        self.stats.pending = self.pending.len();
        cancelled
    }

    /// 视口变化时调用：取消所有不在 `visible` 中的待执行请求，返回取消数量。
    pub fn retain_viewport(&mut self, visible: &[AssetId]) -> usize {
        let mut cancelled = 0;
        let mut kept = Vec::with_capacity(self.pending.len());
        for item in self.pending.drain(..) {
            if visible.contains(&item.asset_id) {
                kept.push(item);
            } else {
                self.cancelled.insert(item.req_id);
                self.cancel_log.push(CancelRecord {
                    req_id: item.req_id,
                    asset_id: item.asset_id,
                    reason: CancelReason::OutOfViewport,
                });
                self.stats.cancelled += 1;
                cancelled += 1;
            }
        }
        self.pending = kept;
        self.stats.pending = self.pending.len();
        cancelled
    }

    /// 某请求是否已被取消（供 Worker 在执行前快速跳过）。
    pub fn is_cancelled(&self, req_id: RequestId) -> bool {
        self.cancelled.contains(&req_id)
    }

    /// 取走取消日志（用于日志/状态栏展示）。
    pub fn take_cancel_log(&mut self) -> Vec<CancelRecord> {
        std::mem::take(&mut self.cancel_log)
    }

    /// 当前统计快照。
    pub fn stats(&self) -> ScheduleStats {
        self.stats
    }

    /// 当前待执行数量。
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// 队列是否为空。
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(value: u64) -> AssetId {
        AssetId(value)
    }

    #[test]
    fn scheduler_prefers_priority_then_lifo() {
        let mut scheduler = ViewportScheduler::new();
        assert!(scheduler.enqueue(RequestId(1), asset(10), RequestKind::Thumbnail, 0));
        assert!(scheduler.enqueue(RequestId(2), asset(11), RequestKind::Thumbnail, 0));
        assert!(scheduler.enqueue(RequestId(3), asset(12), RequestKind::Full, 5));
        assert_eq!(scheduler.pending_len(), 3);

        // 高优先级先出队。
        let first = scheduler.pop_next().expect("first");
        assert_eq!(first.req_id, RequestId(3));
        // 同优先级按后进先出。
        let second = scheduler.pop_next().expect("second");
        assert_eq!(second.req_id, RequestId(2));
        let third = scheduler.pop_next().expect("third");
        assert_eq!(third.req_id, RequestId(1));
        assert!(scheduler.pop_next().is_none());
        assert!(scheduler.is_empty());

        let stats = scheduler.stats();
        assert_eq!(stats.enqueued, 3);
        assert_eq!(stats.dequeued, 3);
        assert_eq!(stats.pending, 0);
    }

    #[test]
    fn scheduler_retain_viewport_cancels_scrolled_out_requests() {
        let mut scheduler = ViewportScheduler::new();
        for index in 0..6u64 {
            scheduler.enqueue(
                RequestId(index + 1),
                asset(100 + index),
                RequestKind::Thumbnail,
                0,
            );
        }
        // 只保留视口内的 100 / 101 / 102。
        let cancelled = scheduler.retain_viewport(&[asset(100), asset(101), asset(102)]);
        assert_eq!(cancelled, 3, "滚出视口的 3 条请求必须被取消");
        assert_eq!(scheduler.pending_len(), 3);
        assert!(scheduler.is_cancelled(RequestId(4)));
        assert!(!scheduler.is_cancelled(RequestId(1)));

        let log = scheduler.take_cancel_log();
        assert_eq!(log.len(), 3);
        assert!(
            log.iter()
                .all(|record| record.reason == CancelReason::OutOfViewport),
            "取消原因应为滚出视口: {log:?}"
        );
        assert_eq!(scheduler.stats().cancelled, 3);

        // 被取消的请求不能再次入队。
        assert!(!scheduler.enqueue(RequestId(4), asset(103), RequestKind::Thumbnail, 0));
    }

    #[test]
    fn scheduler_explicit_cancel_removes_pending_and_records_log() {
        let mut scheduler = ViewportScheduler::new();
        scheduler.enqueue(RequestId(1), asset(1), RequestKind::Thumbnail, 0);
        scheduler.enqueue(RequestId(2), asset(2), RequestKind::Thumbnail, 0);

        assert_eq!(scheduler.cancel(&[RequestId(1), RequestId(9)]), 1);
        assert_eq!(scheduler.pending_len(), 1);
        assert!(scheduler.is_cancelled(RequestId(1)));
        assert!(scheduler.is_cancelled(RequestId(9)), "未入队也需标记取消");

        let log = scheduler.take_cancel_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].req_id, RequestId(1));
        assert_eq!(log[0].asset_id, asset(1));
        assert_eq!(log[0].reason, CancelReason::Explicit);
        assert!(scheduler.take_cancel_log().is_empty());
    }

    #[test]
    fn scheduler_rejects_duplicate_request_ids() {
        let mut scheduler = ViewportScheduler::new();
        assert!(scheduler.enqueue(RequestId(7), asset(1), RequestKind::Thumbnail, 0));
        assert!(!scheduler.enqueue(RequestId(7), asset(2), RequestKind::Thumbnail, 1));
        assert_eq!(scheduler.pending_len(), 1);
        let item = scheduler.pop_next().expect("item");
        assert_eq!(item.asset_id, asset(1), "重复入队不得覆盖原有请求");
    }

    #[test]
    fn scheduler_fast_scroll_keeps_only_last_viewport() {
        // 模拟快速滚动：每帧视口前移 2 项，共 20 项素材。
        let mut scheduler = ViewportScheduler::new();
        let mut next_request = 1u64;
        let mut total_cancelled = 0usize;
        for window_start in (0..20u64).step_by(2) {
            let visible = [
                asset(window_start),
                asset(window_start + 1),
                asset(window_start + 2),
            ];
            for item in &visible {
                scheduler.enqueue(RequestId(next_request), *item, RequestKind::Thumbnail, 0);
                next_request += 1;
            }
            total_cancelled += scheduler.retain_viewport(&visible);
        }
        let stats = scheduler.stats();
        assert!(total_cancelled > 0, "快速滚动必须产生取消");
        assert!(
            stats.cancelled as usize >= total_cancelled,
            "统计的取消数应覆盖视口取消（含重复请求替换）: {} vs {total_cancelled}",
            stats.cancelled
        );
        assert!(
            scheduler.pending_len() <= 3,
            "任何时刻队列长度都不得超过视口容量，实际 {}",
            scheduler.pending_len()
        );
        assert!(!scheduler.take_cancel_log().is_empty());
    }
}
