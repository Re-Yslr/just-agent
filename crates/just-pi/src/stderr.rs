//! 有界 stderr 环形诊断缓冲。
//!
//! stdout 永远只用于 JSONL 协议解析，不写日志。stderr 只进这个有界环（默认 16 KiB），
//! 可以随时快照最后一段；不解析成协议。

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::stderr::private::lock;

/// stderr 的快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StderrSnapshot {
    /// 当前环里的字节（UTF-8 lossy 文本）。最多 capacity 字节。
    pub text: String,
    /// 环当前使用的字节数。
    pub bytes: usize,
    /// 从开始到现在的总字节数（可能大于 capacity，表示被截断过）。
    pub total_bytes: u64,
    /// 是否发生过截断。
    pub truncated: bool,
}

struct StderrState {
    bytes: VecDeque<u8>,
    capacity: usize,
    total_bytes: u64,
}

/// 有界 stderr 环形缓冲（线程安全）。
pub struct StderrRing {
    state: Mutex<StderrState>,
}

impl std::fmt::Debug for StderrRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StderrRing").field("capacity", &self.capacity()).finish()
    }
}

impl StderrRing {
    /// 创建容量为 capacity 字节的环。capacity=0 表示不保留文本（仍计数）。
    pub fn new(capacity: usize) -> Self {
        Self { state: Mutex::new(StderrState { bytes: VecDeque::new(), capacity, total_bytes: 0 }) }
    }

    /// 环容量（字节）。
    pub fn capacity(&self) -> usize {
        lock(&self.state).capacity
    }

    /// 追加一段 stderr 字节；超过容量的旧字节被丢弃。
    pub fn push(&self, bytes: &[u8]) {
        let mut state = lock(&self.state);
        state.total_bytes = state.total_bytes.saturating_add(bytes.len() as u64);
        if state.capacity == 0 {
            return;
        }
        let capacity = state.capacity;
        if bytes.len() >= capacity {
            state.bytes.clear();
            state.bytes.extend(&bytes[bytes.len() - capacity..]);
            return;
        }
        let overflow = (state.bytes.len() + bytes.len()).saturating_sub(state.capacity);
        for _ in 0..overflow {
            state.bytes.pop_front();
        }
        state.bytes.extend(bytes);
    }

    /// 当前环的文本快照（UTF-8 lossy，保证不 panic）。
    pub fn snapshot(&self) -> StderrSnapshot {
        let state = lock(&self.state);
        let raw: Vec<u8> = state.bytes.iter().copied().collect();
        StderrSnapshot {
            text: String::from_utf8_lossy(&raw).into_owned(),
            bytes: raw.len(),
            total_bytes: state.total_bytes,
            truncated: state.total_bytes > state.capacity as u64,
        }
    }

    /// 清空环与计数。
    pub fn clear(&self) {
        let mut state = lock(&self.state);
        state.bytes.clear();
        state.total_bytes = 0;
    }
}

mod private {
    use std::sync::{Mutex, MutexGuard};

    pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_tail_and_counts_total() {
        let ring = StderrRing::new(8);
        ring.push(b"0123456789");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, 8);
        assert_eq!(snap.text, "23456789");
        assert!(snap.truncated);
        assert_eq!(snap.total_bytes, 10);
    }

    #[test]
    fn big_push_keeps_last_capacity_bytes() {
        let ring = StderrRing::new(5);
        ring.push(b"abcdefghij");
        assert_eq!(ring.snapshot().text, "fghij");
    }

    #[test]
    fn invalid_utf8_is_lossy() {
        let ring = StderrRing::new(16);
        ring.push(&[0xff, 0xfe, b'a']);
        assert!(ring.snapshot().text.contains('a'));
    }
}
