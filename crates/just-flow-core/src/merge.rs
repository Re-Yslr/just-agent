//! Merge 节点同一轮输入聚合的纯辅助。
//!
//! 调用方只在某轮全部有效入边都有解析结果后调用 `aggregate_merge_inputs`；
//! 本函数不等待/不调度，只按输入边稳定顺序组织 FlowBatch。

use serde::{Deserialize, Serialize};

use crate::ids::{EdgeId, NodeId, RoundId};
use crate::value::{FlowBatch, FlowBatchEntry, FlowFailure, FlowSignal};

/// 汇合节点的一条已解析入边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeInput {
    /// 该结果所属轮次；根数据可为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 入边 ID。
    pub edge_id: EdgeId,
    /// 输入边在汇合节点上的稳定顺序（小的先进入批值）。
    #[serde(default)]
    pub order: u32,
    /// 来源节点 ID。
    pub source_node_id: NodeId,
    /// 来源节点名（快照）。
    #[serde(default)]
    pub source_node_name: String,
    /// 来源端口名。
    #[serde(default)]
    pub source_port: String,
    /// 已解析的载荷（Value / Batch / Skipped / Failure）。
    pub signal: FlowSignal,
}

impl MergeInput {
    /// 构造一条入边。
    pub fn new(
        edge_id: impl Into<EdgeId>,
        order: u32,
        source_node_id: impl Into<NodeId>,
        source_node_name: impl Into<String>,
        source_port: impl Into<String>,
        signal: FlowSignal,
    ) -> Self {
        Self {
            round_id: None,
            edge_id: edge_id.into(),
            order,
            source_node_id: source_node_id.into(),
            source_node_name: source_node_name.into(),
            source_port: source_port.into(),
            signal,
        }
    }

    /// 设置轮次。
    pub fn with_round_id(mut self, round_id: Option<RoundId>) -> Self {
        self.round_id = round_id;
        self
    }
}

/// 汇合结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeOutcome {
    /// 有至少一个非跳过值：按顺序产出的批值。
    Batch { batch: FlowBatch },
    /// 全部入边跳过（或该轮没有任何值）：输出 Skipped。
    Skipped,
    /// 某条必需入边失败：不输出任何值，收集失败。
    Blocked { failures: Vec<FlowFailure> },
}

impl MergeOutcome {
    /// 是否跳过。
    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped)
    }

    /// 是否被失败阻塞。
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }

    /// 取出批值。
    pub fn as_batch(&self) -> Option<&FlowBatch> {
        match self {
            Self::Batch { batch } => Some(batch),
            _ => None,
        }
    }

    /// 转成边信号：Batch -> FlowSignal::Batch，Skipped -> FlowSignal::Skipped，
    /// Blocked -> 第一条失败的 FlowSignal::Failure（无失败时合成 merge_blocked）。
    pub fn into_signal(self) -> FlowSignal {
        match self {
            Self::Batch { batch } => FlowSignal::Batch(batch),
            Self::Skipped => FlowSignal::Skipped,
            Self::Blocked { failures } => FlowSignal::Failure(
                failures
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| FlowFailure::new("merge_blocked", "汇合的入边失败")),
            ),
        }
    }
}

/// 聚合同一轮次的汇合入边：
///
/// - 只选择 round_id 匹配的输入（Some(r) 匹配 Some(r)；None 匹配 None）；
/// - 按 order 升序（同序按 edge_id 升序）；
/// - 任意入边为 Failure 时返回 MergeOutcome::Blocked，不产出值；
/// - Skipped 不进入批值；
/// - Batch 输入的条目展开并入（保留各自的来源）；
/// - 没有任何非跳过条目（全部 Skipped / 输入为空）时返回 MergeOutcome::Skipped。
pub fn aggregate_merge_inputs(round_id: Option<&RoundId>, inputs: &[MergeInput]) -> MergeOutcome {
    let mut selected: Vec<&MergeInput> = inputs
        .iter()
        .filter(|input| match round_id {
            Some(round_id) => input.round_id.as_ref() == Some(round_id),
            None => input.round_id.is_none(),
        })
        .collect();
    selected
        .sort_by(|left, right| left.order.cmp(&right.order).then_with(|| left.edge_id.cmp(&right.edge_id)));

    let mut failures: Vec<FlowFailure> = Vec::new();
    for input in &selected {
        if let FlowSignal::Failure(failure) = &input.signal {
            failures.push(failure.clone());
        }
    }
    if !failures.is_empty() {
        return MergeOutcome::Blocked { failures };
    }

    let mut entries: Vec<FlowBatchEntry> = Vec::new();
    for input in selected {
        match &input.signal {
            FlowSignal::Value(value) => entries.push(FlowBatchEntry::new(
                input.source_node_id.clone(),
                input.source_node_name.clone(),
                input.source_port.clone(),
                value.clone(),
            )),
            FlowSignal::Batch(batch) => entries.extend(batch.entries.iter().cloned()),
            FlowSignal::Skipped => {}
            FlowSignal::Failure(_) => {}
        }
    }

    if entries.is_empty() {
        MergeOutcome::Skipped
    } else {
        MergeOutcome::Batch { batch: FlowBatch::from_entries(entries) }
    }
}
