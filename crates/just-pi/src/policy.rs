//! 热进程策略：最多 2 个热进程 + 空闲挂起的“可调用 API”。
//!
//! 这个模块是纯数据结构，不创建线程、不读时钟、不自己计时。宿主（just-app）
//! 在自己的定时器 / UI tick 里调用 evaluate(now) 与 admit(id, now)，然后根据
//! 返回的会话 id 调用对应 PiSession 的 suspend() 或 ensure_started()。
//!
//! 默认值：最多 2 个热进程（DEFAULT_MAX_HOT），空闲 5 分钟挂起
//! （DEFAULT_IDLE_TIMEOUT）。上限与超时都由调用方构造时传入。

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 默认最多同时 2 个热进程。
pub const DEFAULT_MAX_HOT: usize = 2;
/// 默认空闲挂起阈值（5 分钟）。
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
struct Entry {
    is_hot: bool,
    last_activity: Instant,
}

/// 热进程策略（可调用 API，不含后台线程）。
#[derive(Debug, Clone)]
pub struct HotProcessPolicy {
    max_hot: usize,
    idle_timeout: Duration,
    sessions: HashMap<String, Entry>,
}

impl Default for HotProcessPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_HOT, DEFAULT_IDLE_TIMEOUT)
    }
}

impl HotProcessPolicy {
    /// 新建策略。max_hot 至少为 1；0 会被抬高到 1。
    pub fn new(max_hot: usize, idle_timeout: Duration) -> Self {
        Self { max_hot: max_hot.max(1), idle_timeout, sessions: HashMap::new() }
    }

    /// 当前最大热进程数。
    pub fn max_hot(&self) -> usize {
        self.max_hot
    }

    /// 当前空闲挂起阈值。
    pub fn idle_timeout(&self) -> Duration {
        self.idle_timeout
    }

    /// 调整最大热进程数。已有超额由下一次 admit 或手工处理。
    pub fn set_max_hot(&mut self, max_hot: usize) {
        self.max_hot = max_hot.max(1);
    }

    /// 热进程数量。
    pub fn hot_count(&self) -> usize {
        self.sessions.values().filter(|e| e.is_hot).count()
    }

    /// 某会话是否热。
    pub fn is_hot(&self, session_id: &str) -> bool {
        self.sessions.get(session_id).is_some_and(|e| e.is_hot)
    }

    /// 记录一次活动：该会话是热的，最近活动时间设为 now。
    pub fn mark_active(&mut self, session_id: &str, now: Instant) {
        let entry =
            self.sessions.entry(session_id.to_owned()).or_insert(Entry { is_hot: true, last_activity: now });
        entry.is_hot = true;
        entry.last_activity = now;
    }

    /// 标记该会话已经冷（suspend 完成）。保留记录，以后 admit 可再用。
    pub fn mark_cold(&mut self, session_id: &str) {
        if let Some(entry) = self.sessions.get_mut(session_id) {
            entry.is_hot = false;
        }
    }

    /// 完全移除该会话（关闭会话时调用）。
    pub fn forget(&mut self, session_id: &str) {
        self.sessions.remove(session_id);
    }

    /// 请求把一个会话变为热。返回需要先挂起的会话 id 列表（可能为空）。
    ///
    /// 已热：只更新活动时间。未热且未满：直接加入。已满：选最久未活动的
    /// hot_count - max_hot + 1 个热会话标记为冷并返回。调用方按返回列表去
    /// suspend 对应 PiSession，然后对自己传入的 id 调 ensure_started()。
    pub fn admit(&mut self, session_id: &str, now: Instant) -> Vec<String> {
        if let Some(entry) = self.sessions.get_mut(session_id) {
            if entry.is_hot {
                entry.last_activity = now;
                return Vec::new();
            }
        }

        let mut hot: Vec<(String, Instant)> = self
            .sessions
            .iter()
            .filter(|(_, e)| e.is_hot)
            .map(|(id, e)| (id.clone(), e.last_activity))
            .collect();
        hot.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let mut evicted = Vec::new();
        if self.sessions.values().filter(|e| e.is_hot).count() >= self.max_hot {
            let need = self.sessions.values().filter(|e| e.is_hot).count() - self.max_hot + 1;
            for (id, _) in hot.into_iter().take(need) {
                if let Some(e) = self.sessions.get_mut(&id) {
                    e.is_hot = false;
                }
                evicted.push(id);
            }
        }

        self.sessions.insert(session_id.to_owned(), Entry { is_hot: true, last_activity: now });
        evicted
    }

    /// 找出并标记所有空闲超时的热会话；返回调用方应挂起的 id（最旧在前）。
    pub fn collect_idle(&mut self, now: Instant) -> Vec<String> {
        let mut idle: Vec<(String, Instant)> = self
            .sessions
            .iter()
            .filter(|(_, e)| e.is_hot && now.saturating_duration_since(e.last_activity) >= self.idle_timeout)
            .map(|(id, e)| (id.clone(), e.last_activity))
            .collect();
        idle.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let ids: Vec<String> = idle.into_iter().map(|(id, _)| id).collect();
        for id in &ids {
            if let Some(e) = self.sessions.get_mut(id) {
                e.is_hot = false;
            }
        }
        ids
    }

    /// collect_idle 的同义名字：宿主定时 tick 直接调用它。
    pub fn evaluate(&mut self, now: Instant) -> Vec<String> {
        self.collect_idle(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn default_is_two_hot() {
        let policy = HotProcessPolicy::default();
        assert_eq!(policy.max_hot(), 2);
        assert_eq!(policy.idle_timeout(), Duration::from_secs(300));
    }

    #[test]
    fn admit_caps_at_two_by_evicting_least_recently_used() {
        let base = Instant::now();
        let mut p = HotProcessPolicy::default();
        assert!(p.admit("a", at(base, 0)).is_empty());
        assert!(p.admit("b", at(base, 1)).is_empty());
        assert_eq!(p.hot_count(), 2);
        p.mark_active("a", at(base, 2));
        let evicted = p.admit("c", at(base, 3));
        assert_eq!(evicted, vec!["b".to_owned()]);
        assert_eq!(p.hot_count(), 2);
        assert!(p.is_hot("a") && p.is_hot("c") && !p.is_hot("b"));
    }

    #[test]
    fn collect_idle_returns_oldest_first_and_marks_cold() {
        let base = Instant::now();
        let mut p = HotProcessPolicy::new(2, Duration::from_secs(10));
        p.admit("a", at(base, 0));
        p.admit("b", at(base, 5));
        assert_eq!(p.collect_idle(at(base, 12)), vec!["a".to_owned()]);
        assert!(!p.is_hot("a"));
        assert!(p.is_hot("b"));
        assert_eq!(p.collect_idle(at(base, 20)), vec!["b".to_owned()]);
        assert!(!p.is_hot("b"));
    }

    #[test]
    fn admit_existing_hot_only_touches() {
        let base = Instant::now();
        let mut p = HotProcessPolicy::default();
        p.admit("a", at(base, 0));
        p.admit("b", at(base, 1));
        assert!(p.admit("a", at(base, 5)).is_empty());
        assert_eq!(p.hot_count(), 2);
    }
}
