//! 任务时间线 GPUI 视图（JA-32）：任务树、时间脉络、周期报告与讨论。
//!
//! 纯状态与派生在本文件前半部分（`TimelineUiState` / `build_task_tree_layout`），
//! GPUI 渲染在后半部分；不直接访问数据库或网络，所有写操作交给 `TaskTimelineHost`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, Render, Rgba,
    SharedString, Stateful, Window, div, prelude::*, px, relative,
};
use just_contracts::{ServiceError, ServiceResult};
use just_ui::components::{self, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::{Theme, ThemeMode};
use just_workbench::task_timeline::{
    Annotation, AnnotationTarget, CheckpointPreview, ChronicleEntry, ChronicleFilter, ChronicleModel,
    ControlAction, ControlOutcomeStatus, Measure, MeasureMap, ProgressParts, ReportSource, TaskPriority,
    TaskTimelineStatus, TimelineImportOptions, TimelineTask, TimelineTree, TimelineView, chronicle_model,
    day_label, effective_priority, estimate_timing, format_approx_duration, format_clock, format_duration_ms,
    format_progress, format_weight, is_group, leaves, local_day_key, measure_tasks, parse_checkpoint,
    pending_action, preview_checkpoint, report_level_badge, report_level_label,
};

use crate::text_input::WorkbenchTextInput;

/// 时间线右侧视图的顶层页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineTab {
    /// 任务树。
    #[default]
    Tasks,
    /// 时间脉络。
    Chronicle,
}

/// 任务筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskFilter {
    /// 全部。
    #[default]
    All,
    /// 未完成（pending/active/paused/blocked）。
    Unfinished,
    /// 进行中。
    Active,
    /// 阻塞或暂停。
    BlockedOrPaused,
}

impl TaskFilter {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Unfinished => "未完成",
            Self::Active => "进行中",
            Self::BlockedOrPaused => "阻塞/暂停",
        }
    }
}

/// 自动折叠模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollapseMode {
    /// 默认：折叠已完成的 L1 组，并聚合已完成叶子。
    #[default]
    Stage,
    /// 只折叠/聚合已完成叶子，不折叠组。
    Leaf,
    /// 不自动折叠。
    None,
}

impl CollapseMode {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Stage => "主任务折叠",
            Self::Leaf => "叶子折叠",
            Self::None => "全部展开",
        }
    }
}

/// 筛选计数（叶子维度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskFilterCounts {
    /// 全部未移除叶子。
    pub all: usize,
    /// 未完成叶子。
    pub unfinished: usize,
    /// 进行中叶子。
    pub active: usize,
    /// 阻塞/暂停叶子。
    pub blocked_paused: usize,
}

/// 任务树行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskRowKind {
    /// 组/阶段行。
    Group,
    /// 叶子行。
    Leaf,
    /// 已完成叶子聚合折叠行。
    Fold,
}

/// 任务树的一行（供 GPUI 渲染与纯状态测试）。
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRow {
    /// 行类型。
    pub kind: TaskRowKind,
    /// 行 id（任务 id 或 fold id）。
    pub id: String,
    /// 任务 id（Fold 行为 None）。
    pub task_id: Option<String>,
    /// 层级（根任务的 depth=0；Fold 与所在叶子同层）。
    pub depth: usize,
    /// 组是否展开。
    pub expanded: bool,
    /// 是否因自动折叠而收起（点击行先展开）。
    pub auto_collapsed: bool,
    /// Fold 中已完成项数量。
    pub fold_count: usize,
    /// Fold 预览标题（前两项用 、连接）。
    pub fold_preview: String,
    /// Fold 额外项数量。
    pub fold_more: usize,
    /// 父组是否为并行组。
    pub parallel_parent: Option<String>,
    /// 并行组内的路数（1 起）。
    pub parallel_lane: Option<usize>,
    /// 同级权重占比（仅同级权重不等时 Some）。
    pub weight_share: Option<f64>,
}

/// 任务树布局结果。
#[derive(Debug, Clone, PartialEq)]
pub struct TaskTreeLayout {
    /// 树 id。
    pub tree_id: String,
    /// 行（按显示顺序）。
    pub rows: Vec<TaskRow>,
    /// 派生度量。
    pub measures: MeasureMap,
    /// 筛选计数。
    pub counts: TaskFilterCounts,
    /// 根度量。
    pub root: Option<Measure>,
    /// 已完成叶子数。
    pub done_leaves: usize,
    /// 全部未移除叶子数。
    pub total_leaves: usize,
}

/// 时间脉络日分组。
#[derive(Debug, Clone, PartialEq)]
pub struct ChronicleDayGroup {
    /// 本地日期键。
    pub key: String,
    /// 日标题（今天/昨天/M 月 D 日 周X）。
    pub label: String,
    /// 条目（最新在前）。
    pub entries: Vec<ChronicleEntry>,
}

/// 详情目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineDetail {
    /// 计划详情。
    Plan {
        /// 树 id。
        tree_id: String,
    },
    /// 任务详情。
    Task {
        /// 树 id。
        tree_id: String,
        /// 任务 id。
        task_id: String,
    },
    /// 报告详情。
    Report {
        /// 报告 id。
        report_id: String,
    },
    /// 讨论详情。
    Annotation {
        /// 讨论 id。
        annotation_id: String,
    },
}

/// 导入预览状态。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportPreviewState {
    /// 检查点原文（≤2 MiB）。
    pub content: String,
    /// 预览。
    pub preview: CheckpointPreview,
    /// 是否在导入后通知智能体继续。
    pub notify_agent: bool,
}

/// 纯 UI 状态（无 GPUI 依赖，可单测）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TimelineUiState {
    /// 顶层页签。
    pub tab: TimelineTab,
    /// 任务筛选。
    pub filter: TaskFilter,
    /// 自动折叠模式。
    pub collapse_mode: CollapseMode,
    /// 时间脉络筛选。
    pub chronicle_filter: ChronicleFilterUi,
    /// 是否显示无活动时段。
    pub show_no_activity: bool,
    /// 手动展开的组/折叠行 id。
    pub manual_expanded: HashSet<String>,
    /// 手动收起的组 id。
    pub manual_collapsed: HashSet<String>,
    /// 已展开的任务演进簇 id。
    pub expanded_milestones: HashSet<String>,
    /// 已展开的下级报告的报告 id。
    pub expanded_reports: HashSet<String>,
    /// 当前详情。
    pub detail: Option<TimelineDetail>,
    /// 导入预览（有值时显示确认弹窗）。
    pub import_preview: Option<ImportPreviewState>,
    /// 操作错误。
    pub error: Option<String>,
    /// 导出成功提示/路径。
    pub export_notice: Option<String>,
    /// 树容器键盘光标所在行。
    pub cursor_row: usize,
}

/// 时间脉络筛选（UI 侧镜像，便于与核心解耦）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChronicleFilterUi {
    /// 全部。
    #[default]
    All,
    /// 周期报告。
    Reports,
    /// 任务演进。
    Milestones,
    /// 讨论。
    Discussions,
}

impl ChronicleFilterUi {
    /// 对应核心筛选。
    pub const fn core(self) -> ChronicleFilter {
        match self {
            Self::All => ChronicleFilter::All,
            Self::Reports => ChronicleFilter::Reports,
            Self::Milestones => ChronicleFilter::Milestones,
            Self::Discussions => ChronicleFilter::Discussions,
        }
    }

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部脉络",
            Self::Reports => "周期报告",
            Self::Milestones => "任务演进",
            Self::Discussions => "讨论",
        }
    }
}

impl TimelineUiState {
    /// 新建默认状态（任务页、主任务折叠）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 重置当前会话的视图状态（切换会话时调用）。
    pub fn reset_for_conversation(&mut self) {
        *self = Self::default();
    }

    /// 切换页签。
    pub fn set_tab(&mut self, tab: TimelineTab) {
        self.tab = tab;
    }

    /// 设置筛选；切到非全部时清空键盘光标与错误不清理。
    pub fn set_filter(&mut self, filter: TaskFilter) {
        self.filter = filter;
        self.cursor_row = 0;
    }

    /// 设置折叠模式。
    pub fn set_collapse_mode(&mut self, mode: CollapseMode) {
        self.collapse_mode = mode;
        self.cursor_row = 0;
    }

    /// 切换组展开/收起。`expanded` 为当前状态，`auto_collapsed` 表示当前由自动折叠收起。
    pub fn toggle_group(&mut self, id: &str, expanded: bool, auto_collapsed: bool) {
        if !expanded {
            self.manual_collapsed.remove(id);
            self.manual_expanded.insert(id.to_owned());
            let _ = auto_collapsed;
        } else {
            self.manual_expanded.remove(id);
            self.manual_collapsed.insert(id.to_owned());
        }
    }

    /// 切换已完成叶子的聚合折叠行（展开/收起）。
    pub fn toggle_fold(&mut self, fold_id: &str) {
        if self.manual_expanded.contains(fold_id) {
            self.manual_expanded.remove(fold_id);
        } else {
            self.manual_expanded.insert(fold_id.to_owned());
        }
    }

    /// 切换任务演进簇展开。
    pub fn toggle_milestone(&mut self, id: &str) {
        if !self.expanded_milestones.insert(id.to_owned()) {
            self.expanded_milestones.remove(id);
        }
    }

    /// 切换报告的下级汇总展开。
    pub fn toggle_report(&mut self, id: &str) {
        if !self.expanded_reports.insert(id.to_owned()) {
            self.expanded_reports.remove(id);
        }
    }

    /// 打开详情。
    pub fn open_detail(&mut self, detail: TimelineDetail) {
        self.detail = Some(detail);
        self.error = None;
    }

    /// 关闭详情/预览（Esc 的第一层）。
    pub fn close_overlay(&mut self) -> bool {
        if self.import_preview.take().is_some() {
            return true;
        }
        if self.detail.take().is_some() {
            return true;
        }
        false
    }

    /// 构建当前任务树布局。
    pub fn task_layout(&self, tree: &TimelineTree) -> TaskTreeLayout {
        build_task_tree_layout(
            tree,
            self.filter,
            self.collapse_mode,
            &self.manual_expanded,
            &self.manual_collapsed,
        )
    }

    /// 时间脉络（按当前筛选与显示无活动开关）。
    pub fn chronicle_model(&self, view: &TimelineView) -> ChronicleModel {
        chronicle_model(
            &view.trees,
            &view.annotations,
            &view.reports,
            self.chronicle_filter.core(),
            self.show_no_activity,
        )
    }

    /// 顶层「时间脉络 N」：不受当前筛选/显示开关影响的全量计数。
    pub fn chronicle_total(view: &TimelineView) -> usize {
        chronicle_model(&view.trees, &view.annotations, &view.reports, ChronicleFilter::All, true).counts.all
    }

    /// 时间脉络分类计数（随显示无活动开关变化）。
    pub fn chronicle_counts(&self, view: &TimelineView) -> just_workbench::task_timeline::ChronicleCounts {
        chronicle_model(
            &view.trees,
            &view.annotations,
            &view.reports,
            ChronicleFilter::All,
            self.show_no_activity,
        )
        .counts
    }
}

/// 筛选计数：基于未移除叶子。
pub fn task_filter_counts(tasks: &[TimelineTask]) -> TaskFilterCounts {
    let leaves = leaves(tasks);
    let mut counts = TaskFilterCounts { all: leaves.len(), ..Default::default() };
    for task in &leaves {
        match task.status {
            TaskTimelineStatus::Pending
            | TaskTimelineStatus::Active
            | TaskTimelineStatus::Paused
            | TaskTimelineStatus::Blocked => {
                counts.unfinished += 1;
            }
            _ => {}
        }
        match task.status {
            TaskTimelineStatus::Active => counts.active += 1,
            TaskTimelineStatus::Blocked | TaskTimelineStatus::Paused => counts.blocked_paused += 1,
            _ => {}
        }
    }
    counts
}

fn filter_selected_leaf(task: &TimelineTask, filter: TaskFilter) -> bool {
    if task.status == TaskTimelineStatus::Retired {
        return false;
    }
    match filter {
        TaskFilter::All => true,
        TaskFilter::Unfinished => task.status.is_unfinished(),
        TaskFilter::Active => task.status == TaskTimelineStatus::Active,
        TaskFilter::BlockedOrPaused => {
            matches!(task.status, TaskTimelineStatus::Blocked | TaskTimelineStatus::Paused)
        }
    }
}

fn sibling_weight_share(task: &TimelineTask, tasks: &[TimelineTask]) -> Option<f64> {
    let siblings: Vec<&TimelineTask> = tasks
        .iter()
        .filter(|item| item.status != TaskTimelineStatus::Retired && item.parent == task.parent)
        .collect();
    if siblings.len() < 2 {
        return None;
    }
    let first = siblings[0].weight;
    if siblings.iter().all(|item| (item.weight - first).abs() < 1e-9) {
        return None;
    }
    let total: f64 = siblings.iter().map(|item| item.weight.max(0.0)).sum();
    (total > 0.0).then_some(task.weight.max(0.0) / total)
}

/// 纯函数：根据筛选、折叠模式与手动展开状态生成任务树行。
pub fn build_task_tree_layout(
    tree: &TimelineTree,
    filter: TaskFilter,
    collapse_mode: CollapseMode,
    manual_expanded: &HashSet<String>,
    manual_collapsed: &HashSet<String>,
) -> TaskTreeLayout {
    let measures = measure_tasks(&tree.tasks);
    let counts = task_filter_counts(&tree.tasks);
    let all_leaves = leaves(&tree.tasks);
    let total_leaves = all_leaves.len();
    let done_leaves = all_leaves.iter().filter(|task| task.status == TaskTimelineStatus::Done).count();
    let leaf_ids: HashSet<&str> = all_leaves.iter().map(|task| task.id.as_str()).collect();
    let mut visible_ids: HashSet<String> = HashSet::new();
    if filter == TaskFilter::All {
        for task in &tree.tasks {
            if task.status != TaskTimelineStatus::Retired {
                visible_ids.insert(task.id.clone());
            }
        }
    } else {
        for leaf in &all_leaves {
            if !filter_selected_leaf(leaf, filter) {
                continue;
            }
            let mut cursor = Some(leaf.id.clone());
            while let Some(id) = cursor {
                if !visible_ids.insert(id.clone()) {
                    break;
                }
                cursor = tree.tasks.iter().find(|task| task.id == id).and_then(|task| task.parent.clone());
            }
        }
    }
    let fold_enabled = filter == TaskFilter::All && collapse_mode != CollapseMode::None;
    let mut rows = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn walk(
        parent: Option<&str>,
        depth: usize,
        tree: &TimelineTree,
        visible_ids: &HashSet<String>,
        leaf_ids: &HashSet<&str>,
        fold_enabled: bool,
        filter: TaskFilter,
        collapse_mode: CollapseMode,
        manual_expanded: &HashSet<String>,
        manual_collapsed: &HashSet<String>,
        measures: &MeasureMap,
        rows: &mut Vec<TaskRow>,
    ) {
        let children: Vec<&TimelineTask> = tree
            .tasks
            .iter()
            .filter(|task| {
                task.status != TaskTimelineStatus::Retired
                    && task.parent.as_deref() == parent
                    && visible_ids.contains(&task.id)
            })
            .collect();
        let mut index = 0usize;
        while index < children.len() {
            let task = children[index];
            if fold_enabled && task.status == TaskTimelineStatus::Done && leaf_ids.contains(task.id.as_str())
            {
                let mut end = index + 1;
                while end < children.len()
                    && children[end].status == TaskTimelineStatus::Done
                    && leaf_ids.contains(children[end].id.as_str())
                {
                    end += 1;
                }
                let run = &children[index..end];
                if run.len() >= 2 {
                    let fold_id = format!("fold:{}:{}", parent.unwrap_or("root"), task.id);
                    if !manual_expanded.contains(&fold_id) {
                        let preview =
                            run.iter().take(2).map(|item| item.title.clone()).collect::<Vec<_>>().join("、");
                        rows.push(TaskRow {
                            kind: TaskRowKind::Fold,
                            id: fold_id,
                            task_id: None,
                            depth,
                            expanded: false,
                            auto_collapsed: false,
                            fold_count: run.len(),
                            fold_preview: preview,
                            fold_more: run.len().saturating_sub(2),
                            parallel_parent: None,
                            parallel_lane: None,
                            weight_share: None,
                        });
                        index = end;
                        continue;
                    }
                }
            }
            let measure = measures.get(&Some(task.id.clone()));
            let has_children = tree.tasks.iter().any(|child| {
                child.status != TaskTimelineStatus::Retired
                    && child.parent.as_deref() == Some(task.id.as_str())
            });
            let parallel_parent = task
                .parent
                .as_deref()
                .and_then(|parent_id| tree.tasks.iter().find(|item| item.id == parent_id))
                .filter(|parent_task| {
                    parent_task.mode == just_workbench::task_timeline::TimelineMode::Parallel
                })
                .map(|parent_task| parent_task.id.clone());
            if has_children {
                let auto_condition = filter == TaskFilter::All
                    && collapse_mode == CollapseMode::Stage
                    && depth == 0
                    && measure.is_some_and(|measure| measure.status == TaskTimelineStatus::Done);
                // 非「全部」筛选强制展开祖先组（忽略手动收起），确保匹配叶子可见且无折叠行。
                let expanded = if filter != TaskFilter::All {
                    true
                } else if manual_collapsed.contains(&task.id) {
                    false
                } else if manual_expanded.contains(&task.id) {
                    true
                } else {
                    !auto_condition
                };
                rows.push(TaskRow {
                    kind: TaskRowKind::Group,
                    id: task.id.clone(),
                    task_id: Some(task.id.clone()),
                    depth,
                    expanded,
                    auto_collapsed: auto_condition && !expanded,
                    fold_count: 0,
                    fold_preview: String::new(),
                    fold_more: 0,
                    parallel_parent,
                    parallel_lane: None,
                    weight_share: sibling_weight_share(task, &tree.tasks),
                });
                if expanded {
                    walk(
                        Some(task.id.as_str()),
                        depth + 1,
                        tree,
                        visible_ids,
                        leaf_ids,
                        fold_enabled,
                        filter,
                        collapse_mode,
                        manual_expanded,
                        manual_collapsed,
                        measures,
                        rows,
                    );
                }
            } else {
                let lane = parallel_parent.as_ref().and_then(|parent_id| {
                    tree.tasks
                        .iter()
                        .filter(|item| {
                            item.status != TaskTimelineStatus::Retired
                                && item.parent.as_deref() == Some(parent_id.as_str())
                        })
                        .position(|item| item.id == task.id)
                        .map(|index| index + 1)
                });
                rows.push(TaskRow {
                    kind: TaskRowKind::Leaf,
                    id: task.id.clone(),
                    task_id: Some(task.id.clone()),
                    depth,
                    expanded: true,
                    auto_collapsed: false,
                    fold_count: 0,
                    fold_preview: String::new(),
                    fold_more: 0,
                    parallel_parent,
                    parallel_lane: lane,
                    weight_share: sibling_weight_share(task, &tree.tasks),
                });
            }
            index += 1;
        }
    }

    walk(
        None,
        0,
        tree,
        &visible_ids,
        &leaf_ids,
        fold_enabled,
        filter,
        collapse_mode,
        manual_expanded,
        manual_collapsed,
        &measures,
        &mut rows,
    );
    TaskTreeLayout {
        tree_id: tree.id.clone(),
        rows,
        measures,
        counts,
        root: measure_tasks(&tree.tasks).get(&None).cloned(),
        done_leaves,
        total_leaves,
    }
}

/// 将时间脉络条目按本地日历日分组（输入应已按时间倒序）。
pub fn group_chronicle_by_day(entries: &[ChronicleEntry], now: i64) -> Vec<ChronicleDayGroup> {
    let mut groups: Vec<ChronicleDayGroup> = Vec::new();
    for entry in entries {
        let key = local_day_key(entry.at());
        let matches = groups.last().is_some_and(|group| group.key == key);
        if !matches {
            groups.push(ChronicleDayGroup { key, label: day_label(entry.at(), now), entries: Vec::new() });
        }
        if let Some(group) = groups.last_mut() {
            group.entries.push(entry.clone());
        }
    }
    groups
}

/// 无活动报告数量。
pub fn no_activity_count(view: &TimelineView) -> usize {
    view.reports.iter().filter(|report| report.source == ReportSource::NoActivity).count()
}

/// 从检查点文本构造预览状态（失败返回中文错误，不写库）。
pub fn import_preview_from_text(content: &str) -> ServiceResult<ImportPreviewState> {
    let checkpoint = parse_checkpoint(content)?;
    let preview = preview_checkpoint(&checkpoint)?;
    Ok(ImportPreviewState { content: content.to_owned(), preview, notify_agent: false })
}

/// 优先级中文标签。
pub fn priority_label(priority: Option<TaskPriority>) -> &'static str {
    priority.map(|p| p.as_str()).unwrap_or("无")
}

/// 讨论状态标签（供界面徽标）。
pub fn annotation_status_label(annotation: &Annotation) -> &'static str {
    if let Some(control) = &annotation.control {
        if let Some(outcome) = &control.outcome {
            return outcome.status.label_zh();
        }
        return "待确认";
    }
    if annotation.reply.is_some() { "已回复" } else { "待回复" }
}

/// 时间线宿主回调：由 just-app 注入真实 TaskTimelineService；独立预览可用 Noop。
pub trait TaskTimelineHost: Send + Sync {
    /// 只为当前会话重新读取完整视图。
    fn reload(&self, _conversation_id: &str) -> ServiceResult<TimelineView> {
        Err(unavailable("加载任务时间线"))
    }
    /// 选择树。
    fn select_tree(&self, _conversation_id: &str, _tree_id: &str) -> ServiceResult<()> {
        Err(unavailable("切换任务计划"))
    }
    /// 删除树。
    fn delete_tree(&self, _conversation_id: &str, _tree_id: &str) -> ServiceResult<()> {
        Err(unavailable("删除任务计划"))
    }
    /// 设置优先级（仅 UI）。
    fn set_priority(
        &self,
        _conversation_id: &str,
        _tree_id: &str,
        _task_id: &str,
        _priority: Option<TaskPriority>,
    ) -> ServiceResult<()> {
        Err(unavailable("设置任务优先级"))
    }
    /// 新增讨论。
    fn add_annotation(
        &self,
        _conversation_id: &str,
        _target: AnnotationTarget,
        _text: &str,
    ) -> ServiceResult<Annotation> {
        Err(unavailable("保存讨论"))
    }
    /// 回复讨论。
    fn reply(&self, _conversation_id: &str, _annotation_id: &str, _text: &str) -> ServiceResult<()> {
        Err(unavailable("回复讨论"))
    }
    /// 请求暂停/继续。
    fn request_control(
        &self,
        _conversation_id: &str,
        _target: AnnotationTarget,
        _action: ControlAction,
        _text: &str,
    ) -> ServiceResult<Annotation> {
        Err(unavailable("提交暂停/继续请求"))
    }
    /// 重新推导控制结果。
    fn reconcile_control(&self, _conversation_id: &str, _annotation_id: &str) -> ServiceResult<()> {
        Err(unavailable("刷新控制结果"))
    }
    /// 导出检查点到下载目录，返回最终路径。
    fn export_checkpoint(&self, _conversation_id: &str, _tree_id: Option<&str>) -> ServiceResult<String> {
        Err(unavailable("导出任务计划"))
    }
    /// 异步打开文件选择框；选中的内容稍后通过 TaskTimelineView::receive_import_file 回填。
    fn request_import_file(&self, _conversation_id: &str) -> ServiceResult<()> {
        Err(unavailable("选择要导入的任务树文件"))
    }
    /// 确认导入检查点。
    fn import_checkpoint(
        &self,
        _conversation_id: &str,
        _content: &str,
        _options: TimelineImportOptions,
    ) -> ServiceResult<()> {
        Err(unavailable("导入任务计划"))
    }
}

fn unavailable(what: &str) -> ServiceError {
    ServiceError::unavailable(format!("未接入任务时间线宿主：无法{what}"))
}

/// 无可用的默认宿主（独立预览用）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopTaskTimelineHost;
impl TaskTimelineHost for NoopTaskTimelineHost {}

/// 任务时间线 GPUI 视图：由 just-app 在右栏「时间线」tab 内嵌。
pub struct TaskTimelineView {
    conversation_id: String,
    view: TimelineView,
    loading: bool,
    running: bool,
    theme: ThemeMode,
    reduce_motion: bool,
    host: Arc<dyn TaskTimelineHost>,
    ui: TimelineUiState,
    plan_menu_open: bool,
    collapse_menu_open: bool,
    pending_delete: Option<String>,
    detail_input: Option<Entity<WorkbenchTextInput>>,
    clear_input_on_render: bool,
    focus_handle: FocusHandle,
}

impl TaskTimelineView {
    /// 创建视图；`view` 为真实后端快照。
    pub fn new(
        conversation_id: impl Into<String>,
        view: TimelineView,
        running: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            view,
            loading: false,
            running,
            theme: ThemeMode::default(),
            reduce_motion: false,
            host: Arc::new(NoopTaskTimelineHost),
            ui: TimelineUiState::new(),
            plan_menu_open: false,
            collapse_menu_open: false,
            pending_delete: None,
            detail_input: None,
            clear_input_on_render: false,
            focus_handle: cx.focus_handle(),
        }
    }

    /// 注入宿主回调。
    pub fn with_host(mut self, host: Arc<dyn TaskTimelineHost>) -> Self {
        self.host = host;
        self
    }

    /// 设置主题。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// 设置 reduce_motion。
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    /// 所在会话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 当前纯状态（调试与测试）。
    pub fn state(&self) -> &TimelineUiState {
        &self.ui
    }

    /// 当前快照。
    pub fn view(&self) -> &TimelineView {
        &self.view
    }

    /// 更新快照（后台 TimelineState 通知或宿主写操作后）。
    pub fn set_view(&mut self, view: TimelineView, cx: &mut Context<Self>) {
        self.loading = false;
        self.view = view;
        let alive = match &self.ui.detail {
            None => true,
            Some(TimelineDetail::Plan { tree_id }) => self.view.trees.iter().any(|tree| &tree.id == tree_id),
            Some(TimelineDetail::Task { tree_id, task_id }) => self
                .view
                .trees
                .iter()
                .find(|tree| &tree.id == tree_id)
                .is_some_and(|tree| tree.tasks.iter().any(|task| &task.id == task_id)),
            Some(TimelineDetail::Report { report_id }) => {
                self.view.reports.iter().any(|report| &report.id == report_id)
            }
            Some(TimelineDetail::Annotation { annotation_id }) => {
                self.view.annotations.iter().any(|annotation| &annotation.id == annotation_id)
            }
        };
        if !alive {
            self.ui.detail = None;
            self.clear_input_on_render = true;
        }
        cx.notify();
    }

    /// 设置加载态。
    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        cx.notify();
    }

    /// 更新会话是否运行中（运行中禁用导入/删除）。
    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        self.running = running;
        cx.notify();
    }

    /// 更新主题。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        if let Some(input) = &self.detail_input {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    /// 更新 reduce_motion。
    pub fn set_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        self.reduce_motion = reduce_motion;
        cx.notify();
    }

    /// 接收文件选择线程的结果：Ok(Some(content)) 打开导入预览；Ok(None) 为取消。
    pub fn receive_import_file(
        &mut self,
        conversation_id: &str,
        content: Result<Option<String>, String>,
        cx: &mut Context<Self>,
    ) {
        if conversation_id != self.conversation_id {
            return;
        }
        if self.running {
            self.ui.import_preview = None;
            self.ui.error = Some("会话运行中，不能导入任务计划".to_owned());
            cx.notify();
            return;
        }
        match content {
            Ok(Some(text)) => match import_preview_from_text(&text) {
                Ok(preview) => {
                    self.ui.error = None;
                    self.ui.import_preview = Some(preview);
                }
                Err(error) => self.ui.error = Some(error.message().to_owned()),
            },
            Ok(None) => {}
            Err(error) => self.ui.error = Some(error),
        }
        cx.notify();
    }

    fn open_detail(&mut self, detail: TimelineDetail, cx: &mut Context<Self>) {
        self.ui.open_detail(detail);
        self.clear_input_on_render = true;
        self.cx_notify(cx);
    }

    fn cx_notify(&self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn ensure_detail_input(&mut self, cx: &mut Context<Self>) -> Entity<WorkbenchTextInput> {
        if let Some(input) = &self.detail_input {
            return input.clone();
        }
        let theme = self.theme;
        let placeholder = match &self.ui.detail {
            Some(TimelineDetail::Annotation { .. }) => "回复讨论，保存并通知模型",
            Some(TimelineDetail::Report { .. }) => "补充报告讨论，保存并通知模型",
            _ => "写下讨论或阻塞，保存并通知模型",
        };
        let input = cx.new(|cx| WorkbenchTextInput::new(placeholder, theme, cx));
        self.detail_input = Some(input.clone());
        input
    }

    fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.ui.import_preview.take().is_some() {
            // 导入预览关闭后不删原文。
        }
        self.ui.detail = None;
        self.clear_input_on_render = true;
        cx.notify();
    }

    fn apply_host_result(&mut self, result: ServiceResult<()>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.ui.error = None;
                match self.host.reload(&self.conversation_id) {
                    Ok(view) => {
                        self.loading = false;
                        self.view = view;
                    }
                    Err(error) => self.ui.error = Some(error.message().to_owned()),
                }
            }
            Err(error) => self.ui.error = Some(error.message().to_owned()),
        }
        cx.notify();
    }

    fn activate_row(&mut self, row: &TaskRow, cx: &mut Context<Self>) {
        match row.kind {
            TaskRowKind::Fold => {
                self.ui.toggle_fold(&row.id);
                cx.notify();
            }
            TaskRowKind::Group if !row.expanded => {
                self.ui.toggle_group(&row.id, row.expanded, row.auto_collapsed);
                cx.notify();
            }
            TaskRowKind::Group | TaskRowKind::Leaf => {
                if let (Some(tree), Some(task_id)) = (self.view.active_tree(), row.task_id.clone()) {
                    let tree_id = tree.id.clone();
                    self.open_detail(TimelineDetail::Task { tree_id, task_id }, cx);
                }
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.ui.detail.is_some() || self.ui.import_preview.is_some() {
                self.close_overlay(cx);
            } else if self.plan_menu_open || self.collapse_menu_open || self.pending_delete.is_some() {
                self.plan_menu_open = false;
                self.collapse_menu_open = false;
                self.pending_delete = None;
                cx.notify();
            }
            return;
        }
        if self.ui.detail.is_some() || self.ui.import_preview.is_some() || self.ui.tab != TimelineTab::Tasks {
            return;
        }
        let Some(tree) = self.view.active_tree().cloned() else {
            return;
        };
        let layout = self.ui.task_layout(&tree);
        if layout.rows.is_empty() {
            return;
        }
        match key {
            "up" => {
                self.ui.cursor_row = self.ui.cursor_row.saturating_sub(1);
                cx.notify();
            }
            "down" => {
                self.ui.cursor_row = (self.ui.cursor_row + 1).min(layout.rows.len() - 1);
                cx.notify();
            }
            "home" => {
                self.ui.cursor_row = 0;
                cx.notify();
            }
            "end" => {
                self.ui.cursor_row = layout.rows.len() - 1;
                cx.notify();
            }
            "enter" | "space" => {
                if let Some(row) = layout.rows.get(self.ui.cursor_row).cloned() {
                    self.activate_row(&row, cx);
                }
            }
            "left" => {
                if let Some(row) = layout.rows.get(self.ui.cursor_row).cloned() {
                    if row.kind == TaskRowKind::Group && row.expanded {
                        self.ui.toggle_group(&row.id, true, false);
                        cx.notify();
                    } else if row.kind == TaskRowKind::Fold {
                        self.ui.manual_expanded.remove(&row.id);
                        cx.notify();
                    }
                }
            }
            "right" => {
                if let Some(row) = layout.rows.get(self.ui.cursor_row).cloned() {
                    if row.kind == TaskRowKind::Group && !row.expanded {
                        self.ui.toggle_group(&row.id, false, row.auto_collapsed);
                        cx.notify();
                    } else if row.kind == TaskRowKind::Fold {
                        self.ui.manual_expanded.insert(row.id.clone());
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    fn submit_detail_input(
        &mut self,
        input: &Entity<WorkbenchTextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).content().trim().to_owned();
        if text.is_empty() {
            self.ui.error = Some("请先输入讨论或回复内容".to_owned());
            cx.notify();
            return;
        }
        let detail = self.ui.detail.clone();
        let result: ServiceResult<()> = match detail {
            Some(TimelineDetail::Annotation { annotation_id }) => {
                let annotation = self.view.annotations.iter().find(|item| item.id == annotation_id);
                if annotation.is_some_and(|item| item.reply.is_some()) {
                    Err(ServiceError::conflict("该讨论已有回复，不能覆盖"))
                } else {
                    self.host.reply(&self.conversation_id, &annotation_id, &text).map(|_| ())
                }
            }
            Some(TimelineDetail::Task { tree_id, task_id }) => self
                .host
                .add_annotation(
                    &self.conversation_id,
                    AnnotationTarget::Task { tree: tree_id, task: task_id },
                    &text,
                )
                .map(|_| ()),
            Some(TimelineDetail::Plan { tree_id }) => self
                .host
                .add_annotation(&self.conversation_id, AnnotationTarget::Tree { tree: tree_id }, &text)
                .map(|_| ()),
            Some(TimelineDetail::Report { report_id }) => self
                .host
                .add_annotation(&self.conversation_id, AnnotationTarget::Report { report: report_id }, &text)
                .map(|_| ()),
            None => Err(ServiceError::invalid_input("没有打开的详情")),
        };
        if result.is_ok() {
            if self.ui.detail.as_ref().is_some_and(|detail| matches!(detail, TimelineDetail::Report { .. })) {
                // 报告详情新增讨论后仍停留在报告详情；不自动切换。
            }
            input.update(cx, |input, cx| input.clear(window, cx));
        }
        self.apply_host_result(result, cx);
    }

    fn request_tree_control(&mut self, tree_id: &str, action: ControlAction, cx: &mut Context<Self>) {
        let text = match action {
            ControlAction::Pause => "请求暂停整个计划，等待模型确认。",
            ControlAction::Resume => "请求继续执行整个计划，等待模型确认。",
        };
        let result = self
            .host
            .request_control(
                &self.conversation_id,
                AnnotationTarget::Tree { tree: tree_id.to_owned() },
                action,
                text,
            )
            .map(|_| ());
        self.apply_host_result(result, cx);
    }

    fn confirm_delete_tree(&mut self, tree_id: &str, cx: &mut Context<Self>) {
        if self.running {
            self.ui.error = Some("会话运行中，不能删除任务计划".to_owned());
            cx.notify();
            return;
        }
        let result = self.host.delete_tree(&self.conversation_id, tree_id);
        self.pending_delete = None;
        if result.is_ok()
            && self
                .ui
                .detail
                .as_ref()
                .is_some_and(|detail| matches!(detail, TimelineDetail::Plan { tree_id: id } if id == tree_id))
        {
            self.ui.detail = None;
        }
        self.apply_host_result(result, cx);
    }

    fn export_tree(&mut self, tree_id: Option<&str>, cx: &mut Context<Self>) {
        match self.host.export_checkpoint(&self.conversation_id, tree_id) {
            Ok(path) => {
                self.ui.export_notice = Some(format!("已导出任务树：{path}"));
                self.ui.error = None;
            }
            Err(error) => self.ui.error = Some(error.message().to_owned()),
        }
        cx.notify();
    }

    fn render_top_bar(
        &self,
        theme: &Theme,
        view: &TimelineView,
        tree: Option<&TimelineTree>,
        layout: Option<&TaskTreeLayout>,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let chronicle_total = TimelineUiState::chronicle_total(view);
        let tabs = div()
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .child(self.render_tab_button(
                theme,
                "timeline-tab-tasks",
                "任务",
                self.ui.tab == TimelineTab::Tasks,
                cx,
                |this| {
                    this.ui.set_tab(TimelineTab::Tasks);
                },
            ))
            .child(self.render_tab_button(
                theme,
                "timeline-tab-chronicle",
                &format!("时间脉络 {chronicle_total}"),
                self.ui.tab == TimelineTab::Chronicle,
                cx,
                |this| this.ui.set_tab(TimelineTab::Chronicle),
            ));
        let mut right = div().flex().items_center().gap(theme.spacing.xxs);
        if view.trees.len() > 1 {
            let index =
                tree.and_then(|tree| view.trees.iter().position(|item| item.id == tree.id)).unwrap_or(0);
            let previous = if index > 0 { Some(view.trees[index - 1].id.clone()) } else { None };
            let next =
                if index + 1 < view.trees.len() { Some(view.trees[index + 1].id.clone()) } else { None };
            right = right
                .child(self.render_icon_action(
                    theme,
                    "timeline-tree-prev",
                    Icon::ArrowLeft,
                    "上一个任务计划",
                    previous.is_some(),
                    cx,
                    move |this, cx| {
                        if let Some(id) = &previous {
                            let result = this.host.select_tree(&this.conversation_id, id);
                            this.apply_host_result(result, cx);
                        }
                    },
                ))
                .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child(format!(
                    "{}/{}",
                    index + 1,
                    view.trees.len()
                )))
                .child(self.render_icon_action(
                    theme,
                    "timeline-tree-next",
                    Icon::ChevronRight,
                    "下一个任务计划",
                    next.is_some(),
                    cx,
                    move |this, cx| {
                        if let Some(id) = &next {
                            let result = this.host.select_tree(&this.conversation_id, id);
                            this.apply_host_result(result, cx);
                        }
                    },
                ));
        }
        if let (Some(tree), Some(layout)) = (tree, layout) {
            if self.ui.tab == TimelineTab::Tasks {
                let status = layout.root.as_ref().map(|m| m.status).unwrap_or(TaskTimelineStatus::Pending);
                if matches!(
                    status,
                    TaskTimelineStatus::Active
                        | TaskTimelineStatus::Pending
                        | TaskTimelineStatus::Blocked
                        | TaskTimelineStatus::Paused
                ) {
                    let action = if status == TaskTimelineStatus::Paused {
                        ControlAction::Resume
                    } else {
                        ControlAction::Pause
                    };
                    let (icon, label) = if action == ControlAction::Pause {
                        (Icon::CirclePause, "暂停整个计划")
                    } else {
                        (Icon::CirclePlay, "继续整个计划")
                    };
                    let tree_id = tree.id.clone();
                    right = right.child(self.render_icon_action(
                        theme,
                        "timeline-tree-control",
                        icon,
                        label,
                        true,
                        cx,
                        move |this, cx| {
                            this.request_tree_control(&tree_id, action, cx);
                        },
                    ));
                }
            }
        }
        right = right.child(self.render_icon_action(
            theme,
            "timeline-plan-menu",
            Icon::MoreHorizontal,
            "计划操作菜单",
            true,
            cx,
            |this, cx| {
                this.plan_menu_open = !this.plan_menu_open;
                this.collapse_menu_open = false;
                cx.notify();
            },
        ));
        div()
            .h(px(36.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.xs)
            .px(theme.spacing.sm)
            .border_b_1()
            .border_color(c.border)
            .child(tabs)
            .child(right)
    }

    fn render_tab_button(
        &self,
        theme: &Theme,
        id: &'static str,
        label: &str,
        selected: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id(id)
            .h(px(26.0))
            .px(theme.spacing.sm)
            .flex()
            .items_center()
            .rounded(theme.radii.sm)
            .bg(if selected { c.selected } else { c.background })
            .text_color(if selected { c.text_primary } else { c.text_secondary })
            .text_size(theme.typography.micro)
            .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
            .cursor_pointer()
            .aria_label(label.to_owned())
            .hover(move |style| style.bg(c.hover))
            .active(|style| style.opacity(0.82))
            .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, _, cx| {
                action(this);
                cx.notify();
            }))
            .child(label.to_owned())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_icon_action(
        &self,
        theme: &Theme,
        id: &'static str,
        icon: Icon,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let mut button = div()
            .id(id)
            .w(theme.metrics.icon_button)
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radii.sm)
            .aria_label(label)
            .child(icons::icon(icon).text_color(if enabled { c.text_secondary } else { c.text_muted }));
        if enabled {
            button = button
                .cursor_pointer()
                .hover(move |style| style.bg(c.hover))
                .active(|style| style.opacity(0.82))
                .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                .on_click(cx.listener(move |this, _, _, cx| action(this, cx)));
        } else {
            button = button.opacity(0.4);
        }
        button
    }
    fn render_plan_header(
        &self,
        theme: &Theme,
        view: &TimelineView,
        tree: &TimelineTree,
        layout: &TaskTreeLayout,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let root = layout.root.clone().unwrap_or(Measure {
            progress: 0.0,
            remaining_ms: None,
            status: TaskTimelineStatus::Pending,
            parts: Default::default(),
        });
        let now = now_ms();
        let timing = estimate_timing(tree, layout.root.as_ref(), self.running, now, &view.reports);
        let status = root.status;
        let title_id = tree.id.clone();
        let leaves_count = format!("{}/{} 项叶子任务", layout.done_leaves, layout.total_leaves);
        let timing_text = if status == TaskTimelineStatus::Done {
            format!("总耗时 {}", format_duration_ms(timing.elapsed_ms))
        } else if timing.working {
            let active = format_duration_ms(timing.active_work_ms.unwrap_or(timing.elapsed_ms));
            let remaining = timing.remaining_ms.map(format_approx_duration).unwrap_or_else(|| "—".to_owned());
            match timing.estimated_end_at {
                Some(end) => {
                    format!("活跃 {active} · 预计剩余 {remaining} · 预计 {} 完成", format_clock(end))
                }
                None => format!("活跃 {active} · 预计剩余 {remaining}"),
            }
        } else {
            let remaining = timing.remaining_ms.map(format_approx_duration).unwrap_or_else(|| "—".to_owned());
            format!("已用 {} · 预计剩余 {remaining}", format_duration_ms(timing.elapsed_ms))
        };
        let tooltip_text = format!(
            "有效工作时长：{}；日历跨度：{}；预计剩余：{}。\n估算按显式剩余时间优先，否则按进度反推；长时间挂起时改用报告 workMs/ranges 与 20 分钟聚簇的有效工作时长。",
            timing.active_work_ms.map(format_duration_ms).unwrap_or_else(|| "暂无".to_owned()),
            format_duration_ms(timing.elapsed_ms),
            timing.remaining_ms.map(format_approx_duration).unwrap_or_else(|| "暂无".to_owned()),
        );
        let mode = theme.mode;
        let help_tip: SharedString = tooltip_text.into();
        let help = div()
            .id("timeline-help")
            .flex_none()
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .aria_label("时间估算说明")
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
            .child(icons::icon_sized(Icon::CircleHelp, px(14.0)).text_color(c.text_muted))
            .tooltip(move |_, cx| cx.new(|_| TimelineHelpTooltip { text: help_tip.clone(), mode }).into());
        div()
            .id("timeline-plan-header")
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .id("timeline-plan-title")
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .cursor_pointer()
                            .aria_label(format!("查看计划详情：{}", tree.title))
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .rounded(theme.radii.sm)
                            .hover(move |style| style.text_color(c.accent))
                            .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_detail(TimelineDetail::Plan { tree_id: title_id.clone() }, cx);
                            }))
                            .child(tree.title.clone()),
                    )
                    .child(status_badge(theme, status))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(format!("{}%", format_progress(root.progress))),
                    ),
            )
            .child(segmented_progress_bar(theme, &root.parts, 4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_secondary)
                            .child(leaves_count),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_muted)
                                    .child(timing_text),
                            )
                            .child(help),
                    ),
            )
    }

    fn render_filter_bar(&self, theme: &Theme, layout: &TaskTreeLayout, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let counts = layout.counts;
        let filters = [
            (TaskFilter::All, counts.all),
            (TaskFilter::Unfinished, counts.unfinished),
            (TaskFilter::Active, counts.active),
            (TaskFilter::BlockedOrPaused, counts.blocked_paused),
        ];
        let mut filter_buttons = div().flex().items_center().gap(theme.spacing.xxs).flex_wrap();
        for (filter, count) in filters {
            if filter == TaskFilter::BlockedOrPaused && count == 0 {
                continue;
            }
            let selected = self.ui.filter == filter;
            filter_buttons = filter_buttons.child(
                div()
                    .id(format!("timeline-filter-{}", filter.label_zh()))
                    .h(px(26.0))
                    .px(theme.spacing.sm)
                    .flex()
                    .items_center()
                    .rounded(theme.radii.sm)
                    .bg(if selected { c.selected } else { c.background })
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .text_size(theme.typography.micro)
                    .cursor_pointer()
                    .aria_label(format!("筛选：{} {} 项", filter.label_zh(), count))
                    .hover(move |style| style.bg(c.hover))
                    .active(|style| style.opacity(0.82))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ui.set_filter(filter);
                        this.collapse_menu_open = false;
                        cx.notify();
                    }))
                    .child(format!("{} {}", filter.label_zh(), count)),
            );
        }
        let mut row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.xs)
            .px(theme.spacing.md)
            .pb(theme.spacing.xs)
            .child(filter_buttons);
        if self.ui.filter == TaskFilter::All && layout.done_leaves > 0 {
            let label = self.ui.collapse_mode.label_zh();
            row = row.child(
                div()
                    .id("timeline-collapse-trigger")
                    .h(px(24.0))
                    .px(theme.spacing.xs)
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xxs)
                    .flex_none()
                    .rounded(theme.radii.sm)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_color(c.text_secondary)
                    .text_size(theme.typography.micro)
                    .cursor_pointer()
                    .aria_label(format!("折叠方式：{label}"))
                    .hover(move |style| style.bg(c.hover))
                    .focus_visible(move |style| style.border_color(c.focus_ring))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collapse_menu_open = !this.collapse_menu_open;
                        this.plan_menu_open = false;
                        cx.notify();
                    }))
                    .child(label)
                    .child(icons::icon_sized(Icon::ChevronDown, px(12.0)).text_color(c.text_secondary)),
            );
        }
        row
    }

    fn render_collapse_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let mut menu = div()
            .id("timeline-collapse-menu")
            .flex_none()
            .flex()
            .gap(theme.spacing.xs)
            .px(theme.spacing.md)
            .pb(theme.spacing.sm);
        let _ = c;
        for mode in [CollapseMode::Stage, CollapseMode::Leaf, CollapseMode::None] {
            menu = menu.child(
                components::button(
                    theme,
                    format!("timeline-collapse-{}", mode.label_zh()),
                    mode.label_zh(),
                    if self.ui.collapse_mode == mode {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                )
                .h(px(26.0))
                .px(theme.spacing.sm)
                .text_size(theme.typography.micro)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ui.set_collapse_mode(mode);
                    this.collapse_menu_open = false;
                    cx.notify();
                })),
            );
        }
        menu
    }

    fn render_tasks_page(
        &self,
        theme: &Theme,
        view: &TimelineView,
        tree: &TimelineTree,
        layout: &TaskTreeLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let mut content = div().flex().flex_col().gap(theme.spacing.xs).pb(theme.spacing.lg);
        content = content.child(self.render_plan_header(theme, view, tree, layout, cx));
        content = content.child(self.render_filter_bar(theme, layout, cx));
        if self.collapse_menu_open && self.ui.filter == TaskFilter::All && layout.done_leaves > 0 {
            content = content.child(self.render_collapse_menu(theme, cx));
        }
        if self.ui.filter == TaskFilter::All {
            if let Some((report_id, text)) = pending_action(&view.reports) {
                content = content.child(self.render_pending_action_row(theme, report_id, text, cx));
            }
        }
        if layout.rows.is_empty() {
            content = content.child(
                div()
                    .px(theme.spacing.md)
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .text_color(c.text_muted)
                    .text_size(theme.typography.sm)
                    .child("当前筛选下暂无任务。"),
            );
        } else {
            let priorities = effective_priority(&tree.tasks);
            let annotations = &view.annotations;
            let mut rows = Vec::new();
            let mut index = 0usize;
            while index < layout.rows.len() {
                let row = &layout.rows[index];
                if row.kind == TaskRowKind::Leaf && row.parallel_parent.is_some() {
                    let parent = row.parallel_parent.clone().unwrap_or_default();
                    let mut group = div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(theme.spacing.xs)
                        .pl(px(row.depth as f32 * 10.0))
                        .pr(theme.spacing.xs);
                    let mut end = index;
                    while end < layout.rows.len() {
                        let candidate = &layout.rows[end];
                        if candidate.kind != TaskRowKind::Leaf
                            || candidate.parallel_parent.as_deref() != Some(parent.as_str())
                        {
                            break;
                        }
                        let row_index = end;
                        group = group.child(self.render_leaf_row(
                            theme,
                            tree,
                            layout,
                            candidate,
                            row_index,
                            &priorities,
                            annotations,
                            cx,
                            true,
                        ));
                        end += 1;
                    }
                    rows.push(group.into_any_element());
                    index = end;
                    continue;
                }
                let element = match row.kind {
                    TaskRowKind::Group => self
                        .render_group_row(theme, view, tree, layout, row, index, &priorities, annotations, cx)
                        .into_any_element(),
                    TaskRowKind::Leaf => self
                        .render_leaf_row(theme, tree, layout, row, index, &priorities, annotations, cx, false)
                        .into_any_element(),
                    TaskRowKind::Fold => {
                        self.render_fold_row(theme, layout, row, index, cx).into_any_element()
                    }
                };
                rows.push(element);
                index += 1;
            }
            content = content.child(div().flex().flex_col().gap(px(2.0)).px(theme.spacing.xs).children(rows));
        }
        content
    }

    fn render_pending_action_row(
        &self,
        theme: &Theme,
        report_id: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id("timeline-pending-action")
            .mx(theme.spacing.md)
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.sm)
            .py(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .border_1()
            .border_color(c.warning)
            .bg(c.warning_soft)
            .cursor_pointer()
            .aria_label(format!("待操作：{text}，打开最新报告详情"))
            .hover(move |style| style.opacity(0.88))
            .active(|style| style.opacity(0.75))
            .focus_visible(move |style| style.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_detail(TimelineDetail::Report { report_id: report_id.clone() }, cx);
            }))
            .child(soft_badge(theme, "待操作", c.warning, c.warning_soft))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(c.text_primary)
                    .text_size(theme.typography.micro)
                    .child(text),
            )
            .child(icons::icon_sized(Icon::ChevronRight, px(14.0)).text_color(c.warning))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group_row(
        &self,
        theme: &Theme,
        view: &TimelineView,
        tree: &TimelineTree,
        layout: &TaskTreeLayout,
        row: &TaskRow,
        row_index: usize,
        priorities: &HashMap<String, Option<TaskPriority>>,
        annotations: &[Annotation],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let Some(task) = row.task_id.as_deref().and_then(|id| tree.tasks.iter().find(|task| task.id == id))
        else {
            return div().id(format!("timeline-group-missing-{}", row.id));
        };
        let measure = layout.measures.get(&Some(task.id.clone()));
        let progress = measure.map(|m| m.progress).unwrap_or(0.0);
        let status = measure.map(|m| m.status).unwrap_or(task.status);
        let effective = priorities.get(&task.id).copied().flatten();
        let (done_leaves, total_leaves) = group_leaf_counts(&tree.tasks, &task.id);
        let row_for_click = row.clone();
        let arrow_for_click = row.clone();
        let arrow = div()
            .id(format!("timeline-group-arrow-{}", task.id))
            .flex_none()
            .w(px(18.0))
            .h(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radii.xs)
            .cursor_pointer()
            .aria_label(if row.expanded { "收起组" } else { "展开组" })
            .hover(move |style| style.bg(c.hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.ui.toggle_group(
                    &arrow_for_click.id,
                    arrow_for_click.expanded,
                    arrow_for_click.auto_collapsed,
                );
                cx.notify();
            }))
            .child(
                icons::icon_sized(
                    if row.expanded { Icon::ChevronDown } else { Icon::ChevronRight },
                    px(14.0),
                )
                .text_color(c.text_secondary),
            );
        let content = div()
            .flex()
            .items_start()
            .gap(theme.spacing.sm)
            .child(arrow)
            .child(status_icon(theme, status))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child(task.title.clone()),
                            )
                            .when(
                                task.mode == just_workbench::task_timeline::TimelineMode::Parallel,
                                |style| style.child(soft_badge(theme, "并行", c.info, c.info_soft)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.spacing.xs)
                            .child(
                                div().text_size(theme.typography.micro).text_color(c.text_secondary).child(
                                    format!(
                                        "{}% · {done_leaves}/{total_leaves} 项叶子",
                                        format_progress(progress)
                                    ),
                                ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.spacing.xxs)
                                    .when(effective.is_some(), |style| {
                                        style.child(priority_badge(theme, effective))
                                    })
                                    .when(row.weight_share.is_some(), |style| {
                                        style.child(
                                            div()
                                                .text_size(theme.typography.micro)
                                                .text_color(c.text_muted)
                                                .child(format!(
                                                    "权重 {}%",
                                                    format_weight(row.weight_share.unwrap_or(0.0) * 100.0)
                                                )),
                                        )
                                    }),
                            ),
                    ),
            );
        let _ = (view, annotations);
        let hairline = div()
            .w_full()
            .h(px(2.0))
            .mt(theme.spacing.xs)
            .rounded(theme.radii.pill)
            .bg(c.border)
            .overflow_hidden()
            .child(div().h_full().w(relative(progress.clamp(0.0, 1.0) as f32)).bg(c.success));
        div()
            .id(format!("timeline-group-row-{}", task.id))
            .w_full()
            .flex()
            .flex_col()
            .p(theme.spacing.sm)
            .pl(px(row.depth as f32 * 12.0 + 8.0))
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if row_index == self.ui.cursor_row { c.focus_ring } else { c.border })
            .bg(c.surface_muted)
            .cursor_pointer()
            .aria_label(format!("{}，{}，点击查看详情", task.title, status.label_zh()))
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.activate_row(&row_for_click, cx);
            }))
            .child(content)
            .child(hairline)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_leaf_row(
        &self,
        theme: &Theme,
        tree: &TimelineTree,
        layout: &TaskTreeLayout,
        row: &TaskRow,
        row_index: usize,
        priorities: &HashMap<String, Option<TaskPriority>>,
        annotations: &[Annotation],
        cx: &mut Context<Self>,
        parallel_card: bool,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let _ = layout;
        let Some(task) = row.task_id.as_deref().and_then(|id| tree.tasks.iter().find(|task| task.id == id))
        else {
            return div().id(format!("timeline-leaf-missing-{}", row.id));
        };
        if task.status == TaskTimelineStatus::Retired {
            return div().id(format!("timeline-leaf-retired-{}", task.id));
        }
        let effective = priorities.get(&task.id).copied().flatten();
        let done = task.done_units();
        let discussion_count = annotations
            .iter()
            .filter(|annotation| matches!(&annotation.target, AnnotationTarget::Task { tree: target_tree, task: target_task } if target_tree == &tree.id && target_task == &task.id))
            .count();
        let open_discussions = annotations
            .iter()
            .filter(|annotation| {
                annotation.reply.is_none()
                    && matches!(&annotation.target, AnnotationTarget::Task { tree: target_tree, task: target_task } if target_tree == &tree.id && target_task == &task.id)
            })
            .count();
        let mut meta = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .flex_wrap()
            .gap(theme.spacing.xxs)
            .max_w(px(160.0));
        if effective.is_some() {
            meta = meta.child(priority_badge(theme, effective));
        }
        if done[1] > 1 {
            meta = meta.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_secondary)
                    .child(format!("{}/{}", done[0], done[1])),
            );
        }
        if let Some(remaining) = task.remaining_ms.filter(|ms| *ms > 0) {
            meta = meta.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_secondary)
                    .child(format_approx_duration(remaining)),
            );
        }
        if discussion_count > 0 {
            let tone = if open_discussions > 0 { c.warning } else { c.text_muted };
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .text_color(tone)
                    .child(icons::icon_sized(Icon::MessageSquare, px(12.0)).text_color(tone))
                    .child(div().text_size(theme.typography.micro).child(discussion_count.to_string())),
            );
        }
        let row_for_click = row.clone();
        let mut body = div().flex().items_start().gap(theme.spacing.sm).w_full();
        if parallel_card {
            body = body.flex_col().items_stretch().gap(theme.spacing.xs);
        } else if row.depth > 0 {
            body = body.child(
                div()
                    .flex_none()
                    .w(px(8.0))
                    .h(px(14.0))
                    .flex()
                    .items_center()
                    .child(div().w_full().h(px(1.0)).bg(c.border)),
            );
        }
        let icon = status_icon(theme, task.status);
        let title_weight =
            if task.status == TaskTimelineStatus::Active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM };
        let show_note = !task.note.trim().is_empty()
            && matches!(
                task.status,
                TaskTimelineStatus::Active | TaskTimelineStatus::Blocked | TaskTimelineStatus::Paused
            );
        let title_block = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .truncate()
                    .text_size(theme.typography.sm)
                    .font_weight(title_weight)
                    .text_color(c.text_primary)
                    .child(task.title.clone()),
            )
            .when(show_note, |style| {
                style.child(
                    div()
                        .truncate()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_muted)
                        .child(task.note.clone()),
                )
            });
        if parallel_card {
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.spacing.xs)
                        .child(
                            div()
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(format!("第 {} 路", row.parallel_lane.unwrap_or(1))),
                        )
                        .child(soft_badge(theme, "并行", c.info, c.info_soft)),
                )
                .child(div().flex().items_start().gap(theme.spacing.sm).child(icon).child(title_block))
                .child(meta);
        } else {
            body = body.child(icon).child(title_block).child(meta);
        }
        div()
            .id(format!("timeline-leaf-row-{}", task.id))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .w_full()
            .when(parallel_card, |style| {
                style
                    .w(px(132.0))
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .p(theme.spacing.sm)
            })
            .when(!parallel_card, |style| style.px(theme.spacing.sm).py(theme.spacing.xs))
            .when(!parallel_card, |style| style.pl(px(row.depth as f32 * 12.0 + 8.0)))
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .aria_label(format!(
                "{}，{}，{}{}",
                task.title,
                task.status.label_zh(),
                format_progress(if task.status == TaskTimelineStatus::Done {
                    1.0
                } else {
                    f64::from(done[0]) / f64::from(done[1].max(1))
                }),
                "%"
            ))
            .hover(move |style| style.bg(c.hover))
            .active(|style| style.opacity(0.85))
            .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
            .when(row_index == self.ui.cursor_row, |style| style.border_1().border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.activate_row(&row_for_click, cx);
            }))
            .child(body)
    }

    fn render_fold_row(
        &self,
        theme: &Theme,
        _layout: &TaskTreeLayout,
        row: &TaskRow,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let row_for_click = row.clone();
        let label = format!(
            "已完成 {} 项 · {}{} / 展开已完成的节点",
            row.fold_count,
            row.fold_preview,
            if row.fold_more > 0 { format!(" / +{}", row.fold_more) } else { String::new() }
        );
        div()
            .id(format!("timeline-fold-{}", row.id))
            .w_full()
            .pl(px(row.depth as f32 * 12.0 + 26.0))
            .pr(theme.spacing.sm)
            .py(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .border_1()
            .border_color(if row_index == self.ui.cursor_row { c.focus_ring } else { c.border })
            .bg(c.surface_muted)
            .cursor_pointer()
            .aria_label(label.clone())
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.activate_row(&row_for_click, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(icons::icon_sized(Icon::Check, px(14.0)).text_color(c.success))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_secondary)
                            .child(label),
                    ),
            )
    }
    fn render_plan_menu(
        &self,
        theme: &Theme,
        view: &TimelineView,
        tree: Option<&TimelineTree>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let has_tree = tree.is_some();
        let mut menu = div()
            .id("timeline-plan-menu-panel")
            .mx(theme.spacing.sm)
            .mb(theme.spacing.xs)
            .p(theme.spacing.xs)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_md();
        let tree_id = tree.map(|tree| tree.id.clone());
        let detail_tree = tree_id.clone();
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-plan-detail",
            "计划详情与讨论",
            has_tree,
            cx,
            move |this, cx| {
                if let Some(tree_id) = &detail_tree {
                    this.open_detail(TimelineDetail::Plan { tree_id: tree_id.clone() }, cx);
                }
            },
        ));
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-expand-all",
            "全部展开",
            true,
            cx,
            |this, cx| {
                this.ui.set_collapse_mode(CollapseMode::None);
                this.ui.manual_collapsed.clear();
                this.ui.manual_expanded.clear();
                cx.notify();
            },
        ));
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-collapse-all",
            "全部收起",
            has_tree,
            cx,
            move |this, cx| {
                this.ui.set_collapse_mode(CollapseMode::Stage);
                this.ui.manual_expanded.clear();
                if let Some(tree) = this.view.active_tree() {
                    let groups: Vec<String> = tree
                        .tasks
                        .iter()
                        .filter(|task| {
                            task.status != TaskTimelineStatus::Retired && is_group(&tree.tasks, &task.id)
                        })
                        .map(|task| task.id.clone())
                        .collect();
                    this.ui.manual_collapsed = groups.into_iter().collect();
                }
                cx.notify();
            },
        ));
        let can_import = !self.running;
        let import_conversation = self.conversation_id.clone();
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-import",
            "导入任务树",
            can_import,
            cx,
            move |this, cx| {
                let result = this.host.request_import_file(&import_conversation);
                if let Err(error) = result {
                    this.ui.error = Some(error.message().to_owned());
                }
                this.plan_menu_open = false;
                cx.notify();
            },
        ));
        let can_export = has_tree;
        let export_tree = tree_id.clone();
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-export",
            "导出任务树",
            can_export,
            cx,
            move |this, cx| {
                this.plan_menu_open = false;
                this.export_tree(export_tree.as_deref(), cx);
            },
        ));
        let can_delete = has_tree && !self.running;
        let delete_tree = tree_id.clone();
        menu = menu.child(self.render_menu_item(
            theme,
            "timeline-menu-delete",
            "删除任务树",
            can_delete,
            cx,
            move |this, cx| {
                this.pending_delete = delete_tree.clone();
                this.plan_menu_open = false;
                cx.notify();
            },
        ));
        let _ = view;
        menu
    }

    fn render_menu_item(
        &self,
        theme: &Theme,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let mut item = div()
            .id(id)
            .h(px(30.0))
            .px(theme.spacing.sm)
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .aria_label(label)
            .text_size(theme.typography.sm)
            .text_color(if enabled { c.text_primary } else { c.text_muted })
            .child(label);
        if enabled {
            item = item
                .cursor_pointer()
                .hover(move |style| style.bg(c.hover))
                .active(|style| style.opacity(0.82))
                .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                .on_click(cx.listener(move |this, _, _, cx| action(this, cx)));
        } else {
            item = item.opacity(0.45);
        }
        item
    }

    fn render_notices(&self, theme: &Theme, view: &TimelineView, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut notices = div().flex().flex_col().gap(theme.spacing.xs).flex_none();
        if let Some(error) = &self.ui.error {
            notices = notices.child(notice_bar(theme, error, c.danger, c.danger_soft));
        }
        if let Some(error) = &view.error {
            notices = notices.child(notice_bar(theme, error, c.warning, c.warning_soft));
        }
        if let Some(path) = &self.ui.export_notice {
            notices = notices.child(notice_bar(theme, path, c.success, c.success_soft));
        }
        if let Some(tree_id) = self.pending_delete.clone() {
            let title = self
                .view
                .trees
                .iter()
                .find(|tree| tree.id == tree_id)
                .map(|tree| tree.title.clone())
                .unwrap_or_default();
            let confirm_tree = tree_id.clone();
            notices = notices.child(
                div()
                    .mx(theme.spacing.sm)
                    .p(theme.spacing.sm)
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.danger)
                    .bg(c.danger_soft)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.danger)
                            .child(format!("确认删除「{title}」？此操作不可恢复。")),
                    )
                    .child(
                        components::button(theme, "timeline-delete-cancel", "取消", ButtonVariant::Ghost)
                            .h(px(26.0))
                            .px(theme.spacing.sm)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_delete = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        components::button(theme, "timeline-delete-confirm", "删除", ButtonVariant::Danger)
                            .h(px(26.0))
                            .px(theme.spacing.sm)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_delete_tree(&confirm_tree, cx);
                            })),
                    ),
            );
        }
        notices
    }

    fn render_chronicle_page(
        &self,
        theme: &Theme,
        view: &TimelineView,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let counts = self.ui.chronicle_counts(view);
        let model = self.ui.chronicle_model(view);
        let mut content = div().flex().flex_col().gap(theme.spacing.xs).pb(theme.spacing.lg);
        let mut filters = div()
            .flex()
            .items_center()
            .gap(theme.spacing.xxs)
            .flex_wrap()
            .px(theme.spacing.md)
            .pt(theme.spacing.sm);
        for (filter, count) in [
            (ChronicleFilterUi::All, counts.all),
            (ChronicleFilterUi::Reports, counts.reports),
            (ChronicleFilterUi::Milestones, counts.milestones),
            (ChronicleFilterUi::Discussions, counts.discussions),
        ] {
            if filter == ChronicleFilterUi::Discussions && count == 0 {
                continue;
            }
            let selected = self.ui.chronicle_filter == filter;
            filters = filters.child(
                div()
                    .id(format!("chronicle-filter-{}", filter.label_zh()))
                    .h(px(26.0))
                    .px(theme.spacing.sm)
                    .flex()
                    .items_center()
                    .rounded(theme.radii.sm)
                    .bg(if selected { c.selected } else { c.background })
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .text_size(theme.typography.micro)
                    .cursor_pointer()
                    .aria_label(format!("时间脉络筛选：{} {} 条", filter.label_zh(), count))
                    .hover(move |style| style.bg(c.hover))
                    .active(|style| style.opacity(0.82))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ui.chronicle_filter = filter;
                        cx.notify();
                    }))
                    .child(format!("{} {}", filter.label_zh(), count)),
            );
        }
        let no_activity = no_activity_count(view);
        let toggle_on = self.ui.show_no_activity;
        let toggle = div()
            .id("chronicle-toggle-no-activity")
            .h(px(24.0))
            .px(theme.spacing.xs)
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .aria_label(format!("显示无活动时段（{no_activity}）"))
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
            .on_click(cx.listener(|this, _, _, cx| {
                this.ui.show_no_activity = !this.ui.show_no_activity;
                cx.notify();
            }))
            .child(checkbox_box(theme, toggle_on))
            .child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_secondary)
                    .child(format!("显示无活动时段 ({no_activity})")),
            );
        content = content.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(theme.spacing.xs)
                .child(filters)
                .child(div().px(theme.spacing.md).child(toggle)),
        );
        if model.entries.is_empty() {
            content = content.child(
                div()
                    .px(theme.spacing.md)
                    .py(px(32.0))
                    .flex()
                    .justify_center()
                    .text_color(c.text_muted)
                    .text_size(theme.typography.sm)
                    .child("当前筛选下暂无时间脉络记录。"),
            );
        } else {
            let groups = group_chronicle_by_day(&model.entries, now);
            for group in groups {
                let mut day = div().flex().flex_col().gap(theme.spacing.xs).px(theme.spacing.md);
                day = day.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child(group.label),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(c.border)),
                );
                for entry in group.entries {
                    day = day.child(self.render_chronicle_entry(theme, view, &entry, cx));
                    if entry.gap_after_ms() >= 30 * just_workbench::task_timeline::MINUTE_MS {
                        day = day.child(
                            div()
                                .pl(px(52.0))
                                .py(px(2.0))
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(format!("休止 {}", format_duration_ms(entry.gap_after_ms()))),
                        );
                    }
                }
                content = content.child(day);
            }
        }
        content
    }

    fn render_chronicle_entry(
        &self,
        theme: &Theme,
        view: &TimelineView,
        entry: &ChronicleEntry,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let at = entry.at();
        let mut row = div().flex().items_start().gap(theme.spacing.sm).child(
            div()
                .flex_none()
                .w(px(40.0))
                .pt(px(3.0))
                .text_size(theme.typography.micro)
                .text_color(c.text_muted)
                .child(format_clock(at)),
        );
        let dot_tone = match entry {
            ChronicleEntry::Report { report, .. } => {
                if report.summary.user_actions.is_empty() && report.summary.uncertainties.is_empty() {
                    c.info
                } else {
                    c.warning
                }
            }
            ChronicleEntry::Milestone { events, .. } => {
                if events.iter().any(|ev| ev.status == TaskTimelineStatus::Blocked) {
                    c.danger
                } else if events.iter().all(|ev| ev.status == TaskTimelineStatus::Done) {
                    c.success
                } else {
                    c.info
                }
            }
            ChronicleEntry::Discussion { annotation, .. } => {
                if annotation.reply.is_none()
                    && annotation.control.as_ref().is_none_or(|control| control.outcome.is_none())
                {
                    c.warning
                } else {
                    c.border_strong
                }
            }
        };
        row = row.child(
            div()
                .flex_none()
                .w(px(12.0))
                .flex()
                .flex_col()
                .items_center()
                .child(div().w(px(8.0)).h(px(8.0)).mt(px(4.0)).rounded(theme.radii.pill).bg(dot_tone))
                .child(div().w(px(1.0)).h(px(56.0)).bg(c.border)),
        );
        let card: AnyElement = match entry {
            ChronicleEntry::Report { report, child_reports, correlated_tasks, discussion_count, .. } => self
                .render_report_card(
                    theme,
                    view,
                    report,
                    child_reports,
                    correlated_tasks,
                    *discussion_count,
                    cx,
                )
                .into_any_element(),
            ChronicleEntry::Milestone { id, events, .. } => {
                self.render_milestone_card(theme, id, events, cx).into_any_element()
            }
            ChronicleEntry::Discussion { annotation, .. } => {
                self.render_discussion_card(theme, view, annotation, cx).into_any_element()
            }
        };
        row.child(div().flex_1().min_w(px(0.0)).child(card))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_report_card(
        &self,
        theme: &Theme,
        view: &TimelineView,
        report: &just_workbench::task_timeline::TimelineReport,
        child_reports: &[just_workbench::task_timeline::TimelineReport],
        correlated_tasks: &[just_workbench::task_timeline::CorrelatedTask],
        discussion_count: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let report_id = report.id.clone();
        let mut card = div()
            .id(format!("chronicle-report-{}", report.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .aria_label(format!(
                "周期报告：{}，点击查看详情",
                report.summary.progress.first().cloned().unwrap_or_default()
            ))
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_detail(TimelineDetail::Report { report_id: report_id.clone() }, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(soft_badge(theme, &report_level_badge(report.level), c.info, c.info_soft))
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(if report.source == ReportSource::NoActivity {
                                "无活动时段"
                            } else {
                                "周期报告"
                            }),
                    )
                    .child(div().flex_1().min_w(px(0.0)))
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(format!("{} 次调用", report.tool_count)),
                    )
                    .when(discussion_count > 0, |style| {
                        style.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .text_color(c.text_muted)
                                .child(
                                    icons::icon_sized(Icon::MessageSquare, px(12.0)).text_color(c.text_muted),
                                )
                                .child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .child(discussion_count.to_string()),
                                ),
                        )
                    }),
            );
        for line in report.summary.progress.iter().take(2) {
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.xs)
                    .child(div().mt(px(6.0)).w(px(4.0)).h(px(4.0)).rounded(theme.radii.pill).bg(c.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_primary)
                            .child(line.clone()),
                    ),
            );
        }
        if let Some(action) = report.summary.user_actions.first() {
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.xs)
                    .child(soft_badge(theme, "待操作", c.warning, c.warning_soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.warning)
                            .child(action.clone()),
                    ),
            );
        }
        if let Some(uncertain) = report.summary.uncertainties.first() {
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.xs)
                    .child(soft_badge(theme, "待确认", c.info, c.info_soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(uncertain.clone()),
                    ),
            );
        }
        for correlated in correlated_tasks.iter().take(3) {
            let tree_id = correlated.tree_id.clone();
            let task_id = correlated.task_id.clone();
            card = card.child(
                div()
                    .id(format!("chronicle-linked-task-{}-{}", correlated.tree_id, correlated.task_id))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .pl(px(8.0))
                    .text_size(theme.typography.micro)
                    .text_color(c.info)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .aria_label(format!("关联任务：{}，点击查看任务详情", correlated.task_title))
                    .hover(move |style| style.underline().bg(c.hover))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_task_detail_any(&tree_id, &task_id, cx);
                    }))
                    .child(icons::icon_sized(Icon::ListTree, px(12.0)).text_color(c.info))
                    .child(format!("关联任务 · {}", correlated.task_title)),
            );
        }
        if !child_reports.is_empty() {
            let report_id = report.id.clone();
            let expanded = self.ui.expanded_reports.contains(&report.id);
            let label = if expanded {
                "收起下级汇总".to_owned()
            } else {
                format!("下级汇总 {} 份", child_reports.len())
            };
            card = card.child(
                div()
                    .id(format!("chronicle-children-toggle-{}", report.id))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .aria_label(label.clone())
                    .hover(move |style| style.bg(c.hover))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ui.toggle_report(&report_id);
                        cx.notify();
                    }))
                    .child(
                        icons::icon_sized(
                            if expanded { Icon::ChevronDown } else { Icon::ChevronRight },
                            px(12.0),
                        )
                        .text_color(c.text_secondary),
                    )
                    .child(div().text_size(theme.typography.micro).text_color(c.text_secondary).child(label)),
            );
            if expanded {
                for child in child_reports {
                    card = card.child(
                        div().pl(px(14.0)).text_size(theme.typography.micro).text_color(c.text_muted).child(
                            format!(
                                "· {}：{}",
                                report_level_badge(child.level),
                                child.summary.progress.first().cloned().unwrap_or_default()
                            ),
                        ),
                    );
                }
            }
        }
        let _ = view;
        card
    }

    fn render_milestone_card(
        &self,
        theme: &Theme,
        id: &str,
        events: &[just_workbench::task_timeline::ChronicleMilestoneEvent],
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let expanded = self.ui.expanded_milestones.contains(id);
        let visible = if expanded { events.len() } else { events.len().min(3) };
        let mut card = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("任务演进"),
                    )
                    .child(div().flex_1().min_w(px(0.0)))
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(format!("推进 {} 项任务", events.len())),
                    ),
            );
        for event in events.iter().take(visible) {
            let tree_id = event.tree_id.clone();
            let task_id = event.task_id.clone();
            let delta = match event.from_progress {
                Some(from) => format!("{}% → {}%", format_progress(from), format_progress(event.to_progress)),
                None => format!("{}%", format_progress(event.to_progress)),
            };
            card = card.child(
                div()
                    .id(format!("chronicle-event-{}-{}-{}", event.tree_id, event.task_id, event.at))
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .p(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .aria_label(format!("{}，{}，{}", event.task_title, event.status.label_zh(), delta))
                    .hover(move |style| style.bg(c.hover))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_task_detail_any(&tree_id, &task_id, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_primary)
                                    .child(event.task_title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_muted)
                                    .child(delta),
                            )
                            .child(status_badge(theme, event.status)),
                    )
                    .when(!event.note.trim().is_empty(), |style| {
                        style.child(
                            div()
                                .truncate()
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(event.note.clone()),
                        )
                    }),
            );
        }
        if events.len() > 3 {
            let id = id.to_owned();
            let visible_label =
                if expanded { "收起".to_owned() } else { format!("展开其余 {} 项", events.len() - 3) };
            let aria_label = if expanded {
                "收起任务演进".to_owned()
            } else {
                format!("展开其余 {} 项任务演进", events.len() - 3)
            };
            card = card.child(
                div()
                    .id(format!("chronicle-events-toggle-{}", id))
                    .self_end()
                    .rounded(theme.radii.sm)
                    .text_size(theme.typography.micro)
                    .text_color(c.info)
                    .cursor_pointer()
                    .aria_label(aria_label)
                    .hover(move |style| style.underline().bg(c.hover))
                    .focus_visible(move |style| style.border_1().border_color(c.focus_ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ui.toggle_milestone(&id);
                        cx.notify();
                    }))
                    .child(visible_label),
            );
        }
        card
    }

    fn render_discussion_card(
        &self,
        theme: &Theme,
        view: &TimelineView,
        annotation: &Annotation,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let id = annotation.id.clone();
        let target_label = annotation_target_label(view, &annotation.target);
        let status = annotation_status_label(annotation);
        let (fg, bg) = annotation_status_colors(theme, annotation);
        let mut card = div()
            .id(format!("chronicle-discussion-{}", annotation.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .aria_label(format!("讨论：{target_label}，{status}"))
            .hover(move |style| style.bg(c.hover))
            .focus_visible(move |style| style.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_detail(TimelineDetail::Annotation { annotation_id: id.clone() }, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("讨论"),
                    )
                    .child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(target_label),
                    )
                    .child(div().flex_1().min_w(px(0.0)))
                    .child(soft_badge(theme, status, fg, bg)),
            )
            .child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_primary)
                    .line_clamp(3)
                    .child(annotation.text.clone()),
            );
        if let Some(reply) = &annotation.reply {
            card = card.child(
                div()
                    .pl(theme.spacing.sm)
                    .border_l_2()
                    .border_color(c.border_strong)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .line_clamp(2)
                    .child(format!("回复：{}", reply.text)),
            );
        }
        card
    }

    fn open_task_detail_any(&mut self, tree_id: &str, task_id: &str, cx: &mut Context<Self>) {
        let active = self.view.active_tree_id.clone();
        let mut result: ServiceResult<()> = Ok(());
        if active.as_deref() != Some(tree_id) {
            result = self.host.select_tree(&self.conversation_id, tree_id);
        }
        if result.is_ok() {
            if let Ok(view) = self.host.reload(&self.conversation_id) {
                self.loading = false;
                self.view = view;
            }
        }
        match result {
            Ok(()) => self.open_detail(
                TimelineDetail::Task { tree_id: tree_id.to_owned(), task_id: task_id.to_owned() },
                cx,
            ),
            Err(error) => {
                self.ui.error = Some(error.message().to_owned());
                cx.notify();
            }
        }
    }

    fn render_annotation_list(
        &self,
        theme: &Theme,
        view: &TimelineView,
        annotations: Vec<&Annotation>,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let mut list = div().flex().flex_col().gap(theme.spacing.xs);
        if annotations.is_empty() {
            list = list
                .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("暂无讨论。"));
        }
        for annotation in annotations {
            let id = annotation.id.clone();
            let status = annotation_status_label(annotation);
            let (fg, bg) = annotation_status_colors(theme, annotation);
            let reply_line =
                annotation.reply.as_ref().map(|reply| format!("回复：{}", reply.text)).unwrap_or_default();
            let mut item = div()
                .id(format!("detail-annotation-{}", annotation.id))
                .flex()
                .items_start()
                .gap(theme.spacing.xs)
                .p(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .border_1()
                .border_color(c.border)
                .cursor_pointer()
                .aria_label(format!("讨论：{}，{}，点击查看讨论详情", annotation.text, status))
                .hover(move |style| style.bg(c.hover))
                .focus_visible(move |style| style.border_color(c.focus_ring))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_detail(TimelineDetail::Annotation { annotation_id: id.clone() }, cx);
                }))
                .child(
                    div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(2.0)).child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_primary)
                            .line_clamp(2)
                            .child(annotation.text.clone()),
                    ),
                )
                .child(soft_badge(theme, status, fg, bg));
            if !reply_line.is_empty() {
                item = item.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_muted)
                        .line_clamp(2)
                        .child(reply_line),
                );
            }
            list = list.child(item);
        }
        let _ = view;
        list
    }

    fn render_detail_input_row(
        &self,
        theme: &Theme,
        input: &Entity<WorkbenchTextInput>,
        button_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let input_clone = input.clone();
        div().flex().flex_col().gap(theme.spacing.xs).child(input.clone()).child(
            components::button(theme, "timeline-detail-submit", button_label, ButtonVariant::Primary)
                .w_full()
                .h(px(28.0))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.submit_detail_input(&input_clone, window, cx);
                })),
        )
    }

    fn render_detail_overlay(
        &self,
        theme: &Theme,
        view: &TimelineView,
        input: &Entity<WorkbenchTextInput>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let Some(detail) = self.ui.detail.clone() else {
            return div().into_any_element();
        };
        let (title, mut body): (&str, Vec<AnyElement>) = match detail.clone() {
            TimelineDetail::Plan { tree_id } => {
                let Some(tree) = view.trees.iter().find(|tree| tree.id == tree_id) else {
                    return div().into_any_element();
                };
                let layout = self.ui.task_layout(tree);
                let root = layout.root.clone().unwrap_or(Measure {
                    progress: 0.0,
                    remaining_ms: None,
                    status: TaskTimelineStatus::Pending,
                    parts: ProgressParts::default(),
                });
                let mut body: Vec<AnyElement> = Vec::new();
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(theme.typography.lg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tree.title.clone()),
                        )
                        .child(status_badge(theme, root.status))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{}%", format_progress(root.progress))),
                        )
                        .into_any_element(),
                );
                body.push(segmented_progress_bar(theme, &root.parts, 4.0).into_any_element());
                body.push(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_secondary)
                        .child(format!(
                            "{}/{} 项叶子任务 · 权重按同级相对努力分配",
                            layout.done_leaves, layout.total_leaves
                        ))
                        .into_any_element(),
                );
                body.push(section_label(theme, "目标说明"));
                body.push(paragraph(
                    theme,
                    if tree.description.trim().is_empty() {
                        "暂无目标说明。"
                    } else {
                        tree.description.as_str()
                    },
                ));
                let discussions: Vec<&Annotation> = view
                    .annotations
                    .iter()
                    .filter(|annotation| match &annotation.target {
                        AnnotationTarget::Tree { tree: target_tree } => target_tree == &tree.id,
                        AnnotationTarget::Task { tree: target_tree, .. } => target_tree == &tree.id,
                        AnnotationTarget::Report { .. } => false,
                    })
                    .collect();
                body.push(section_label(theme, &format!("讨论（{}）", discussions.len())));
                body.push(self.render_annotation_list(theme, view, discussions, cx).into_any_element());
                body.push(section_label(theme, "添加讨论"));
                body.push(
                    self.render_detail_input_row(theme, input, "保存并通知模型", cx).into_any_element(),
                );
                let mut actions = div().flex().items_center().gap(theme.spacing.xs).pt(theme.spacing.xs);
                let export_label =
                    if self.running { "会话运行中，暂不可导出" } else { "导出任务树" };
                let export_id = tree.id.clone();
                let export_button =
                    components::button(theme, "detail-export-plan", export_label, ButtonVariant::Secondary)
                        .h(px(28.0))
                        .flex_1()
                        .when(self.running, |style| style.opacity(0.45))
                        .when(!self.running, |style| {
                            style.on_click(cx.listener(move |this, _, _, cx| {
                                this.export_tree(Some(&export_id), cx);
                            }))
                        });
                let delete_label =
                    if self.running { "会话运行中，暂不可删除" } else { "删除任务树" };
                let delete_id = tree.id.clone();
                let delete_button =
                    components::button(theme, "detail-delete-plan", delete_label, ButtonVariant::Danger)
                        .h(px(28.0))
                        .flex_1()
                        .when(self.running, |style| style.opacity(0.45))
                        .when(!self.running, |style| {
                            style.on_click(cx.listener(move |this, _, _, cx| {
                                this.pending_delete = Some(delete_id.clone());
                                this.close_overlay(cx);
                            }))
                        });
                actions = actions.child(export_button).child(delete_button);
                body.push(actions.into_any_element());
                ("计划详情", body)
            }
            TimelineDetail::Task { tree_id, task_id } => {
                let Some(tree) = view.trees.iter().find(|tree| tree.id == tree_id) else {
                    return div().into_any_element();
                };
                let Some(task) = tree.tasks.iter().find(|task| task.id == task_id) else {
                    return div().into_any_element();
                };
                let measures = measure_tasks(&tree.tasks);
                let measure = measures.get(&Some(task.id.clone()));
                let progress = measure.map(|m| m.progress).unwrap_or(0.0);
                let status = measure.map(|m| m.status).unwrap_or(task.status);
                let effective = effective_priority(&tree.tasks).get(&task.id).copied().flatten();
                let mut body: Vec<AnyElement> = Vec::new();
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(theme.typography.lg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(task.title.clone()),
                        )
                        .child(status_badge(theme, status))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{}%", format_progress(progress))),
                        )
                        .into_any_element(),
                );
                if let Some(measure) = measure {
                    body.push(segmented_progress_bar(theme, &measure.parts, 4.0).into_any_element());
                }
                body.push(section_label(theme, "目标说明"));
                body.push(paragraph(
                    theme,
                    if task.description.trim().is_empty() {
                        "暂无目标说明。"
                    } else {
                        task.description.as_str()
                    },
                ));
                body.push(section_label(theme, "备注"));
                body.push(paragraph(
                    theme,
                    if task.note.trim().is_empty() { "暂无备注。" } else { task.note.as_str() },
                ));
                body.push(section_label(theme, "详情与证据"));
                body.push(paragraph(
                    theme,
                    if task.details.trim().is_empty() { "暂无详情。" } else { task.details.as_str() },
                ));
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(format!("状态 {}", status.label_zh()))
                        .child(format!("权重 {}", format_weight(task.weight)))
                        .child(format!("有效优先级 {}", priority_label(effective)))
                        .into_any_element(),
                );
                body.push(section_label(theme, "优先级（仅 UI 用户可设置）"));
                let mut priority_row = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
                let choices: [Option<TaskPriority>; 5] = [
                    Some(TaskPriority::P0),
                    Some(TaskPriority::P1),
                    Some(TaskPriority::P2),
                    Some(TaskPriority::P3),
                    None,
                ];
                for choice in choices {
                    let selected = task.priority == choice;
                    let conversation = self.conversation_id.clone();
                    let tree_id = tree.id.clone();
                    let task_id = task.id.clone();
                    priority_row = priority_row.child(
                        components::button(
                            theme,
                            format!("detail-priority-{}", choice.map(|p| p.as_str()).unwrap_or("none")),
                            priority_label(choice),
                            if selected { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                        )
                        .h(px(26.0))
                        .px(theme.spacing.sm)
                        .text_size(theme.typography.micro)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = this.host.set_priority(&conversation, &tree_id, &task_id, choice);
                            this.apply_host_result(result, cx);
                        })),
                    );
                }
                body.push(priority_row.into_any_element());
                // 暂停/继续请求。
                if matches!(
                    task.status,
                    TaskTimelineStatus::Active | TaskTimelineStatus::Pending | TaskTimelineStatus::Blocked
                ) {
                    let conversation = self.conversation_id.clone();
                    let target = AnnotationTarget::Task { tree: tree.id.clone(), task: task.id.clone() };
                    body.push(
                        components::button(
                            theme,
                            "detail-request-pause",
                            "请求暂停该任务",
                            ButtonVariant::Secondary,
                        )
                        .h(px(28.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = this
                                .host
                                .request_control(
                                    &conversation,
                                    target.clone(),
                                    ControlAction::Pause,
                                    "请求暂停该任务，等待模型确认。",
                                )
                                .map(|_| ());
                            this.apply_host_result(result, cx);
                        }))
                        .into_any_element(),
                    );
                } else if task.status == TaskTimelineStatus::Paused {
                    let conversation = self.conversation_id.clone();
                    let target = AnnotationTarget::Task { tree: tree.id.clone(), task: task.id.clone() };
                    body.push(
                        components::button(
                            theme,
                            "detail-request-resume",
                            "请求继续该任务",
                            ButtonVariant::Secondary,
                        )
                        .h(px(28.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = this
                                .host
                                .request_control(
                                    &conversation,
                                    target.clone(),
                                    ControlAction::Resume,
                                    "请求继续该任务，等待模型确认。",
                                )
                                .map(|_| ());
                            this.apply_host_result(result, cx);
                        }))
                        .into_any_element(),
                    );
                }
                body.push(section_label(theme, &format!("修订历史（{}）", task.history.len())));
                let mut history = div().flex().flex_col().gap(theme.spacing.xs);
                if task.history.is_empty() {
                    history = history.child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child("暂无历史修订。"),
                    );
                }
                for revision in task.history.iter().rev().take(12) {
                    let delta = match revision.previous_progress {
                        Some(previous) if format_progress(previous) != format_progress(revision.progress) => {
                            format!(
                                "{}% → {}%",
                                format_progress(previous),
                                format_progress(revision.progress)
                            )
                        }
                        _ => format!("{}%", format_progress(revision.progress)),
                    };
                    history = history.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .pl(theme.spacing.sm)
                            .border_l_2()
                            .border_color(c.border)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.spacing.xs)
                                    .child(
                                        div()
                                            .text_size(theme.typography.micro)
                                            .text_color(c.text_muted)
                                            .child(format_clock(revision.at)),
                                    )
                                    .child(soft_badge(
                                        theme,
                                        revision.status.label_zh(),
                                        status_fg(theme, revision.status),
                                        status_bg(theme, revision.status),
                                    ))
                                    .child(
                                        div()
                                            .text_size(theme.typography.micro)
                                            .text_color(c.text_secondary)
                                            .child(delta),
                                    ),
                            )
                            .when(!revision.note.trim().is_empty(), |style| {
                                style.child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_secondary)
                                        .line_clamp(2)
                                        .child(revision.note.clone()),
                                )
                            }),
                    );
                }
                body.push(history.into_any_element());
                let discussions: Vec<&Annotation> = view
                    .annotations
                    .iter()
                    .filter(|annotation| matches!(&annotation.target, AnnotationTarget::Task { tree: target_tree, task: target_task } if target_tree == &tree.id && target_task == &task.id))
                    .collect();
                body.push(section_label(theme, &format!("讨论（{}）", discussions.len())));
                body.push(self.render_annotation_list(theme, view, discussions, cx).into_any_element());
                body.push(section_label(theme, "添加讨论"));
                body.push(
                    self.render_detail_input_row(theme, input, "保存并通知模型", cx).into_any_element(),
                );
                ("任务详情", body)
            }
            TimelineDetail::Report { report_id } => {
                let Some(report) = view.reports.iter().find(|report| report.id == report_id) else {
                    return div().into_any_element();
                };
                let mut body = Vec::new();
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .flex_1()
                                .text_size(theme.typography.lg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("周期报告"),
                        )
                        .child(soft_badge(theme, &report_level_badge(report.level), c.info, c.info_soft))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .text_color(c.text_secondary)
                                .child(format!("{} 次调用", report.tool_count)),
                        )
                        .into_any_element(),
                );
                body.push(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(format!(
                            "周期：{} · {}–{} · {}",
                            report_level_label(report.level),
                            format_clock(report.start_ms),
                            format_clock(report.end_ms),
                            if report.source == ReportSource::NoActivity {
                                "无活动"
                            } else {
                                "模型生成"
                            }
                        ))
                        .into_any_element(),
                );
                body.push(section_label(theme, "进度"));
                for line in &report.summary.progress {
                    body.push(paragraph(theme, line));
                }
                body.push(section_label(theme, "不确定项"));
                if report.summary.uncertainties.is_empty() {
                    body.push(paragraph(theme, "暂无。"));
                } else {
                    for line in &report.summary.uncertainties {
                        body.push(paragraph(theme, line));
                    }
                }
                body.push(section_label(theme, "待用户操作"));
                if report.summary.user_actions.is_empty() {
                    body.push(paragraph(theme, "暂无。"));
                } else {
                    for line in &report.summary.user_actions {
                        body.push(paragraph(theme, line));
                    }
                }
                body.push(section_label(theme, "下级报告"));
                let children: Vec<&just_workbench::task_timeline::TimelineReport> = report
                    .children
                    .iter()
                    .filter_map(|id| view.reports.iter().find(|item| &item.id == id))
                    .collect();
                if children.is_empty() {
                    body.push(paragraph(theme, "暂无下级报告。"));
                } else {
                    for child in children {
                        body.push(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_secondary)
                                .child(format!(
                                    "· {}（{}）：{}",
                                    report_level_badge(child.level),
                                    child.tool_count,
                                    child.summary.progress.first().cloned().unwrap_or_default()
                                ))
                                .into_any_element(),
                        );
                    }
                }
                let discussions: Vec<&Annotation> = view.annotations.iter().filter(|annotation| matches!(&annotation.target, AnnotationTarget::Report { report: target_report } if target_report == &report.id)).collect();
                body.push(section_label(theme, &format!("讨论（{}）", discussions.len())));
                body.push(self.render_annotation_list(theme, view, discussions, cx).into_any_element());
                body.push(section_label(theme, "添加讨论"));
                body.push(
                    self.render_detail_input_row(theme, input, "保存并通知模型", cx).into_any_element(),
                );
                ("报告详情", body)
            }
            TimelineDetail::Annotation { annotation_id } => {
                let Some(annotation) =
                    view.annotations.iter().find(|annotation| annotation.id == annotation_id)
                else {
                    return div().into_any_element();
                };
                let mut body = Vec::new();
                let annotation_header = div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("讨论"),
                    )
                    .child(soft_badge(
                        theme,
                        annotation_status_label(annotation),
                        annotation_status_colors(theme, annotation).0,
                        annotation_status_colors(theme, annotation).1,
                    ));
                body.push(annotation_header.into_any_element());
                let target_line = div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(format!("目标：{}", annotation_target_label(view, &annotation.target)));
                body.push(target_line.into_any_element());
                if let Some(control) = &annotation.control {
                    let action_label = match control.action {
                        ControlAction::Pause => "暂停",
                        ControlAction::Resume => "继续",
                    };
                    let delivery = match control.delivery {
                        just_workbench::task_timeline::ControlDelivery::Sending => "待送达",
                        just_workbench::task_timeline::ControlDelivery::Accepted => "已接受",
                        just_workbench::task_timeline::ControlDelivery::Unknown => "状态未知",
                    };
                    let control_line = div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(format!("控制请求：{action_label} · {delivery}"))
                        .when(control.outcome.is_some(), |style| {
                            style.child(div().text_color(c.text_primary).child(format!(
                                "结果：{}",
                                control.outcome.as_ref().map(|o| o.status.label_zh()).unwrap_or("待确认")
                            )))
                        });
                    body.push(control_line.into_any_element());
                }
                body.push(section_label(theme, "内容"));
                body.push(paragraph(theme, &annotation.text));
                if let Some(reply) = &annotation.reply {
                    body.push(section_label(theme, "回复"));
                    body.push(paragraph(theme, &reply.text));
                    body.push(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(format!("{} · 回复已保存，不可覆盖。", format_clock(reply.created_at)))
                            .into_any_element(),
                    );
                } else {
                    body.push(section_label(theme, "回复"));
                    body.push(
                        self.render_detail_input_row(theme, input, "保存回复并通知模型", cx)
                            .into_any_element(),
                    );
                }
                ("讨论详情", body)
            }
        };
        let close_icon = components::icon_button(theme, "detail-close", Icon::X)
            .aria_label("关闭详情")
            .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)));
        let header = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .flex_1()
                    .text_size(theme.typography.micro)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_secondary)
                    .child(title),
            )
            .child(close_icon);
        let mut panel_children = vec![header.into_any_element()];
        panel_children.append(&mut body);
        let panel = div()
            .id("timeline-detail-panel")
            .w_full()
            .max_w(px(316.0))
            .max_h(relative(0.94))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .rounded(theme.radii.xl)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .children(panel_children);
        div()
            .id("timeline-detail-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .p(theme.spacing.md)
            .bg(c.overlay)
            .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
            .child(panel)
            .into_any_element()
    }

    fn render_import_overlay(
        &self,
        theme: &Theme,
        preview: &ImportPreviewState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let close_icon = components::icon_button(theme, "import-close", Icon::X)
            .aria_label("关闭导入预览")
            .on_click(cx.listener(|this, _, _, cx| {
                this.ui.import_preview = None;
                cx.notify();
            }));
        let notify = preview.notify_agent;
        let toggle_row = |id: &'static str, label: &'static str, checked: bool| -> Stateful<Div> {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .p(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .focus_visible(|style| style.border_1().border_color(c.focus_ring))
                .aria_label(label)
                .hover(move |style| style.bg(c.hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(preview) = this.ui.import_preview.as_mut() {
                        preview.notify_agent = !preview.notify_agent;
                    }
                    cx.notify();
                }))
                .child(checkbox_box(theme, checked))
                .child(div().text_size(theme.typography.xs).text_color(c.text_primary).child(label))
        };
        let confirm_content = preview.content.clone();
        let confirm_notify = preview.notify_agent;
        let confirm = components::button(theme, "import-confirm", "确认导入", ButtonVariant::Primary)
            .flex_1()
            .aria_label("确认导入任务树")
            .focus_visible(|style| style.border_1().border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.running {
                    this.ui.error = Some("会话运行中，不能导入任务计划".to_owned());
                    cx.notify();
                    return;
                }
                let options = TimelineImportOptions { notify_agent: confirm_notify };
                let result = this.host.import_checkpoint(&this.conversation_id, &confirm_content, options);
                if result.is_ok() {
                    this.ui.import_preview = None;
                }
                this.apply_host_result(result, cx);
            }));
        let cancel = components::button(theme, "import-cancel", "取消", ButtonVariant::Secondary).on_click(
            cx.listener(|this, _, _, cx| {
                this.ui.import_preview = None;
                cx.notify();
            }),
        );
        let panel = div()
            .id("timeline-import-panel")
            .w_full()
            .max_w(px(300.0))
            .max_h(relative(0.9))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .rounded(theme.radii.xl)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.spacing.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("导入任务树"),
                    )
                    .child(close_icon),
            )
            .child(
                div()
                    .text_size(theme.typography.lg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(preview.preview.title.clone()),
            )
            .when(!preview.preview.description.trim().is_empty(), |style| {
                style.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(preview.preview.description.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(status_badge(theme, preview.preview.status))
                    .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(format!(
                        "{} 个任务 · {}%",
                        preview.preview.task_count,
                        format_progress(preview.preview.progress)
                    )))
                    .when(preview.preview.active_leaves > 0, |style| {
                        style.child(
                            div()
                                .text_size(theme.typography.micro)
                                .text_color(c.warning)
                                .child(format!("{} 个活动叶子将暂停", preview.preview.active_leaves)),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("导入会创建一棵新的时间线树；活动叶子会置为已暂停并附等待继续的说明。"),
            )
            .child(toggle_row("import-notify-agent", "导入后通知智能体继续执行", notify))
            .child(div().flex().items_center().gap(theme.spacing.sm).child(cancel).child(confirm));
        div()
            .id("timeline-import-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .p(theme.spacing.md)
            .bg(c.overlay)
            .on_click(cx.listener(|this, _, _, cx| {
                this.ui.import_preview = None;
                cx.notify();
            }))
            .child(panel)
            .into_any_element()
    }
}

impl Focusable for TaskTimelineView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TaskTimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let view = self.view.clone();
        let detail_input = if self.ui.detail.is_some() { Some(self.ensure_detail_input(cx)) } else { None };
        if self.clear_input_on_render {
            if let Some(input) = &detail_input {
                input.update(cx, |input, cx| input.clear(window, cx));
            }
            self.clear_input_on_render = false;
        }
        let tree = view.active_tree().cloned();
        let layout = tree.as_ref().map(|tree| self.ui.task_layout(tree));
        if let Some(layout) = &layout {
            if !layout.rows.is_empty() && self.ui.cursor_row >= layout.rows.len() {
                self.ui.cursor_row = layout.rows.len() - 1;
            }
        }
        let now = now_ms();
        let mut root = div()
            .id("task-timeline-root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.sm)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down));
        root = root.child(self.render_top_bar(&theme, &view, tree.as_ref(), layout.as_ref(), cx));
        if self.plan_menu_open {
            root = root.child(self.render_plan_menu(&theme, &view, tree.as_ref(), cx));
        }
        root = root.child(self.render_notices(&theme, &view, cx));
        let body: AnyElement = if self.loading {
            div()
                .flex()
                .justify_center()
                .items_center()
                .py(px(36.0))
                .text_size(theme.typography.sm)
                .text_color(c.text_muted)
                .child("加载中…")
                .into_any_element()
        } else if self.ui.tab == TimelineTab::Chronicle {
            self.render_chronicle_page(&theme, &view, now, cx).into_any_element()
        } else if view.trees.is_empty() {
            let conversation = self.conversation_id.clone();
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme.spacing.sm)
                .px(theme.spacing.lg)
                .py(px(36.0))
                .text_center()
                .child(icons::icon_sized(Icon::ListTree, px(28.0)).text_color(c.text_muted))
                .child(
                    div()
                        .text_size(theme.typography.lg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("暂无任务计划"),
                )
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .text_color(c.text_secondary)
                        .child("智能体规划多步骤任务后，任务树和进度会实时显示在这里。"),
                )
                .child(
                    components::button(
                        &theme,
                        "timeline-empty-import",
                        "导入任务树",
                        ButtonVariant::Secondary,
                    )
                    .when(self.running, |style| style.opacity(0.45))
                    .when(!self.running, |style| {
                        style.on_click(cx.listener(move |this, _, _, cx| {
                            let result = this.host.request_import_file(&conversation);
                            if let Err(error) = result {
                                this.ui.error = Some(error.message().to_owned());
                                cx.notify();
                            }
                        }))
                    }),
                )
                .into_any_element()
        } else if let (Some(tree), Some(layout)) = (tree.as_ref(), layout.as_ref()) {
            self.render_tasks_page(&theme, &view, tree, layout, cx).into_any_element()
        } else {
            div()
                .flex()
                .justify_center()
                .py(px(36.0))
                .text_size(theme.typography.sm)
                .text_color(c.text_muted)
                .child("所选计划不可用")
                .into_any_element()
        };
        root = root
            .child(div().id("task-timeline-scroll").flex_1().min_h(px(0.0)).overflow_y_scroll().child(body));
        if self.ui.detail.is_some() {
            if let Some(input) = &detail_input {
                root = root.child(self.render_detail_overlay(&theme, &view, input, cx));
            }
        }
        if let Some(preview) = self.ui.import_preview.clone() {
            root = root.child(self.render_import_overlay(&theme, &preview, cx));
        }
        root
    }
}

struct TimelineHelpTooltip {
    text: SharedString,
    mode: ThemeMode,
}

impl Render for TimelineHelpTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.mode);
        let c = theme.colors;
        div()
            .w(px(240.0))
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .text_color(c.text_secondary)
            .text_size(theme.typography.micro)
            .child(self.text.clone())
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn soft_badge(theme: &Theme, label: &str, fg: Rgba, bg: Rgba) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(20.0))
        .px(theme.spacing.sm)
        .rounded(theme.radii.sm)
        .bg(bg)
        .text_color(fg)
        .text_size(theme.typography.micro)
        .font_weight(FontWeight::MEDIUM)
        .child(label.to_owned())
}

fn status_fg(theme: &Theme, status: TaskTimelineStatus) -> Rgba {
    let c = theme.colors;
    match status {
        TaskTimelineStatus::Pending => c.text_secondary,
        TaskTimelineStatus::Active => c.info,
        TaskTimelineStatus::Paused => c.warning,
        TaskTimelineStatus::Blocked => c.danger,
        TaskTimelineStatus::Done => c.success,
        TaskTimelineStatus::Retired => c.text_muted,
    }
}

fn status_bg(theme: &Theme, status: TaskTimelineStatus) -> Rgba {
    let c = theme.colors;
    match status {
        TaskTimelineStatus::Pending => c.surface_muted,
        TaskTimelineStatus::Active => c.info_soft,
        TaskTimelineStatus::Paused => c.warning_soft,
        TaskTimelineStatus::Blocked => c.danger_soft,
        TaskTimelineStatus::Done => c.success_soft,
        TaskTimelineStatus::Retired => c.surface_muted,
    }
}

fn status_badge(theme: &Theme, status: TaskTimelineStatus) -> Div {
    soft_badge(theme, status.label_zh(), status_fg(theme, status), status_bg(theme, status))
}

fn priority_badge(theme: &Theme, priority: Option<TaskPriority>) -> Div {
    let c = theme.colors;
    let (fg, bg) = match priority {
        Some(TaskPriority::P0) => (c.danger, c.danger_soft),
        Some(TaskPriority::P1) => (c.warning, c.warning_soft),
        Some(TaskPriority::P2) => (c.info, c.info_soft),
        Some(TaskPriority::P3) => (c.text_secondary, c.surface_muted),
        None => (c.text_muted, c.surface_muted),
    };
    soft_badge(theme, priority_label(priority), fg, bg)
}

fn status_icon(theme: &Theme, status: TaskTimelineStatus) -> AnyElement {
    let c = theme.colors;
    match status {
        TaskTimelineStatus::Done => {
            icons::icon_sized(Icon::CircleCheck, px(14.0)).text_color(c.success).into_any_element()
        }
        TaskTimelineStatus::Active => {
            icons::icon_sized(Icon::LoaderCircle, px(14.0)).text_color(c.info).into_any_element()
        }
        TaskTimelineStatus::Paused => div()
            .w(px(14.0))
            .h(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(px(7.0)).h(px(7.0)).rounded(theme.radii.pill).bg(c.warning))
            .into_any_element(),
        TaskTimelineStatus::Blocked => div()
            .w(px(14.0))
            .h(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(px(7.0)).h(px(7.0)).rounded(theme.radii.pill).bg(c.danger))
            .into_any_element(),
        TaskTimelineStatus::Pending => div()
            .w(px(14.0))
            .h(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(px(6.0)).h(px(6.0)).rounded(theme.radii.pill).bg(c.border_strong))
            .into_any_element(),
        TaskTimelineStatus::Retired => {
            icons::icon_sized(Icon::Minus, px(14.0)).text_color(c.text_muted).into_any_element()
        }
    }
}

fn segmented_progress_bar(theme: &Theme, parts: &ProgressParts, height: f32) -> Div {
    let c = theme.colors;
    let segments = [
        (parts.done.fraction, c.success),
        (parts.active.fraction, c.info),
        (parts.pending.fraction, c.border_strong),
        (parts.blocked.fraction, c.danger),
    ];
    let mut track = div()
        .w_full()
        .h(px(height))
        .flex()
        .flex_row()
        .rounded(theme.radii.pill)
        .bg(c.border)
        .overflow_hidden();
    for (fraction, color) in segments {
        let fraction = fraction.clamp(0.0, 1.0) as f32;
        if fraction > 0.0 {
            track = track.child(div().h_full().w(relative(fraction)).bg(color));
        }
    }
    track
}

fn checkbox_box(theme: &Theme, checked: bool) -> Div {
    let c = theme.colors;
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(theme.radii.xs)
        .border_1()
        .border_color(if checked { c.accent } else { c.border_strong })
        .bg(if checked { c.accent } else { c.input_background })
        .when(checked, |style| {
            style.child(icons::icon_sized(Icon::Check, px(11.0)).text_color(c.accent_foreground))
        })
}

fn notice_bar(theme: &Theme, message: &str, fg: Rgba, bg: Rgba) -> Div {
    div()
        .mx(theme.spacing.sm)
        .px(theme.spacing.sm)
        .py(theme.spacing.xs)
        .rounded(theme.radii.sm)
        .border_1()
        .border_color(fg)
        .bg(bg)
        .text_color(fg)
        .text_size(theme.typography.xs)
        .child(message.to_owned())
}

fn group_leaf_counts(tasks: &[TimelineTask], group_id: &str) -> (usize, usize) {
    let leaves = leaves(tasks);
    let leaf_ids: HashSet<&str> = leaves.iter().map(|task| task.id.as_str()).collect();
    let by_id: HashMap<&str, &TimelineTask> = tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let mut done = 0usize;
    let mut total = 0usize;
    for leaf in &leaves {
        let mut cursor = leaf.parent.as_deref();
        let mut guard = HashSet::new();
        while let Some(parent) = cursor {
            if parent == group_id {
                total += 1;
                if leaf.status == TaskTimelineStatus::Done {
                    done += 1;
                }
                break;
            }
            if !guard.insert(parent) {
                break;
            }
            cursor = by_id.get(parent).and_then(|task| task.parent.as_deref());
        }
    }
    let _ = leaf_ids;
    (done, total)
}

fn annotation_target_label(view: &TimelineView, target: &AnnotationTarget) -> String {
    match target {
        AnnotationTarget::Tree { tree } => view
            .trees
            .iter()
            .find(|item| &item.id == tree)
            .map(|item| format!("计划 · {}", item.title))
            .unwrap_or_else(|| "计划".to_owned()),
        AnnotationTarget::Task { tree, task } => view
            .trees
            .iter()
            .find(|item| &item.id == tree)
            .and_then(|item| item.tasks.iter().find(|item| &item.id == task))
            .map(|item| format!("任务 · {}", item.title))
            .unwrap_or_else(|| "任务".to_owned()),
        AnnotationTarget::Report { report } => view
            .reports
            .iter()
            .find(|item| &item.id == report)
            .map(|item| format!("报告 · {}", report_level_badge(item.level)))
            .unwrap_or_else(|| "报告".to_owned()),
    }
}

fn annotation_status_colors(theme: &Theme, annotation: &Annotation) -> (Rgba, Rgba) {
    let c = theme.colors;
    if let Some(control) = &annotation.control {
        return match control.outcome.as_ref().map(|outcome| outcome.status) {
            Some(ControlOutcomeStatus::Applied) => (c.success, c.success_soft),
            Some(ControlOutcomeStatus::Completed) => (c.success, c.success_soft),
            Some(ControlOutcomeStatus::Unavailable) => (c.danger, c.danger_soft),
            Some(ControlOutcomeStatus::Answered) => (c.warning, c.warning_soft),
            Some(ControlOutcomeStatus::Superseded) => (c.text_muted, c.surface_muted),
            None => (c.warning, c.warning_soft),
        };
    }
    if annotation.reply.is_some() { (c.success, c.success_soft) } else { (c.warning, c.warning_soft) }
}

fn section_label(theme: &Theme, text: &str) -> AnyElement {
    div()
        .text_size(theme.typography.micro)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.colors.text_secondary)
        .child(text.to_owned())
        .into_any_element()
}

fn paragraph(theme: &Theme, text: &str) -> AnyElement {
    div()
        .text_size(theme.typography.xs)
        .text_color(theme.colors.text_primary)
        .line_height(px(19.0))
        .child(text.to_owned())
        .into_any_element()
}
#[cfg(test)]
mod tests {
    use super::*;
    use just_workbench::task_timeline::{
        AnnotationControl, AnnotationReply, ControlDelivery, ReportSummary, TimelineReport,
    };

    fn task(id: &str, parent: Option<&str>, title: &str, status: TaskTimelineStatus) -> TimelineTask {
        TimelineTask {
            id: id.to_owned(),
            parent: parent.map(str::to_owned),
            title: title.to_owned(),
            description: String::new(),
            status,
            done: Some(if status == TaskTimelineStatus::Done { [1, 1] } else { [0, 1] }),
            weight: 1.0,
            remaining_ms: None,
            mode: just_workbench::task_timeline::TimelineMode::Serial,
            note: String::new(),
            details: String::new(),
            priority: None,
            history: Vec::new(),
            created_at: 1,
            updated_at: 1,
        }
    }

    fn sample_tree() -> TimelineTree {
        TimelineTree {
            id: "tree-1".into(),
            conversation_id: "conv-1".into(),
            title: "发布计划".into(),
            description: "完成发布准备".into(),
            tasks: vec![
                task("g1", None, "阶段一", TaskTimelineStatus::Active),
                task("a", Some("g1"), "A 实现", TaskTimelineStatus::Active),
                task("b", Some("g1"), "B 验证", TaskTimelineStatus::Done),
                task("c", Some("g1"), "C 文档", TaskTimelineStatus::Done),
                task("g2", None, "阶段二", TaskTimelineStatus::Done),
                task("d", Some("g2"), "D 收尾", TaskTimelineStatus::Done),
                task("e", Some("g2"), "E 归档", TaskTimelineStatus::Done),
                task("f", None, "F 独立完成", TaskTimelineStatus::Done),
                task("h", None, "H 独立待办", TaskTimelineStatus::Pending),
            ],
            created_at: 1,
            updated_at: 1,
        }
    }

    fn report(id: &str, source: ReportSource, end_ms: i64, user_action: Option<&str>) -> TimelineReport {
        TimelineReport {
            id: id.into(),
            conversation_id: "conv-1".into(),
            tree_id: "tree-1".into(),
            level: 0,
            start_ms: end_ms - 1000,
            end_ms,
            created_at: end_ms,
            policy: "[900000,4,4]".into(),
            children: Vec::new(),
            source,
            tool_count: 2,
            covered: 2,
            context_seq: 0,
            work_ms: Some(1000),
            ranges: None,
            summary: ReportSummary {
                progress: vec!["进展".into()],
                uncertainties: Vec::new(),
                user_actions: user_action.map(str::to_owned).into_iter().collect(),
            },
        }
    }

    #[test]
    fn filter_counts_and_stage_fold_rows() {
        let tree = sample_tree();
        let ids = |layout: &TaskTreeLayout| layout.rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let layout = build_task_tree_layout(
            &tree,
            TaskFilter::All,
            CollapseMode::Stage,
            &HashSet::new(),
            &HashSet::new(),
        );
        assert_eq!(layout.counts.all, 7);
        assert_eq!(layout.counts.unfinished, 2);
        assert_eq!(layout.counts.active, 1);
        assert_eq!(layout.done_leaves, 5);
        assert_eq!(ids(&layout), vec!["g1", "a", "fold:g1:b", "g2", "f", "h"]);
        let fold = layout.rows.iter().find(|row| row.kind == TaskRowKind::Fold).unwrap();
        assert_eq!(fold.fold_count, 2);
        assert_eq!(fold.fold_preview, "B 验证、C 文档");
        assert_eq!(fold.fold_more, 0);
        let g2 = layout.rows.iter().find(|row| row.id == "g2").unwrap();
        assert!(!g2.expanded && g2.auto_collapsed);
        // 非全部筛选强制展开，不生成 fold，也不隐藏进行中。
        let active = build_task_tree_layout(
            &tree,
            TaskFilter::Active,
            CollapseMode::Stage,
            &HashSet::new(),
            &HashSet::new(),
        );
        assert_eq!(ids(&active), vec!["g1", "a"]);
        let unfinished = build_task_tree_layout(
            &tree,
            TaskFilter::Unfinished,
            CollapseMode::Stage,
            &HashSet::new(),
            &HashSet::new(),
        );
        assert_eq!(ids(&unfinished), vec!["g1", "a", "h"]);
        let none = build_task_tree_layout(
            &tree,
            TaskFilter::All,
            CollapseMode::None,
            &HashSet::new(),
            &HashSet::new(),
        );
        assert!(none.rows.iter().all(|row| row.kind != TaskRowKind::Fold));
        assert!(none.rows.iter().find(|row| row.id == "g2").is_some_and(|row| row.expanded));
    }

    #[test]
    fn manual_expand_collapse_and_fold_toggle() {
        let tree = sample_tree();
        let mut state = TimelineUiState::new();
        state.toggle_group("g2", false, true);
        let layout = state.task_layout(&tree);
        let g2 = layout.rows.iter().find(|row| row.id == "g2").unwrap();
        assert!(g2.expanded && !g2.auto_collapsed);
        assert!(layout.rows.iter().any(|row| row.id == "fold:g2:d"));
        state.toggle_group("g2", true, false);
        assert!(state.task_layout(&tree).rows.iter().all(|row| row.id != "fold:g2:d"));
        // 聚合 fold 展开为独立叶子。
        let mut state = TimelineUiState::new();
        assert!(state.task_layout(&tree).rows.iter().any(|row| row.id == "fold:g1:b"));
        state.toggle_fold("fold:g1:b");
        let rows = state.task_layout(&tree).rows;
        assert!(rows.iter().all(|row| row.id != "fold:g1:b"));
        assert!(rows.iter().any(|row| row.id == "b" && row.kind == TaskRowKind::Leaf));
        assert!(rows.iter().any(|row| row.id == "c" && row.kind == TaskRowKind::Leaf));
        // 全部展开/收起策略。
        state.set_collapse_mode(CollapseMode::None);
        assert!(!state.task_layout(&tree).rows.iter().any(|row| row.id == "g2" && !row.expanded));
    }

    #[test]
    fn non_all_filters_force_expand_manually_collapsed_groups() {
        let tree = sample_tree();
        let mut state = TimelineUiState::new();
        // 默认全部筛选下手动收起 g1。
        state.toggle_group("g1", true, false);
        let collapsed = state.task_layout(&tree);
        let g1 = collapsed.rows.iter().find(|row| row.id == "g1").unwrap();
        assert!(!g1.expanded);
        assert!(collapsed.rows.iter().all(|row| row.id != "a"));

        // 切到「进行中」：必须强制展开，忽略 manual_collapsed，匹配叶子全部出现且无 Fold。
        state.filter = TaskFilter::Active;
        let active = state.task_layout(&tree);
        let g1 = active.rows.iter().find(|row| row.id == "g1").unwrap();
        assert!(g1.expanded, "非全部筛选必须强制展开被手动收起的组");
        assert!(!g1.auto_collapsed);
        let ids: Vec<&str> = active.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["g1", "a"]);
        assert!(active.rows.iter().all(|row| row.kind != TaskRowKind::Fold));

        // 「未完成」同样强制展开，a 与 h 全部可见且无 Fold。
        state.filter = TaskFilter::Unfinished;
        let unfinished = state.task_layout(&tree);
        let g1 = unfinished.rows.iter().find(|row| row.id == "g1").unwrap();
        assert!(g1.expanded);
        let ids: Vec<&str> = unfinished.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["g1", "a", "h"]);
        assert!(unfinished.rows.iter().all(|row| row.kind != TaskRowKind::Fold));

        // 切回「全部」后仍尊重用户的手动收起状态。
        state.filter = TaskFilter::All;
        let all = state.task_layout(&tree);
        let g1 = all.rows.iter().find(|row| row.id == "g1").unwrap();
        assert!(!g1.expanded);
    }

    #[test]
    fn chronicle_filters_toggle_and_day_grouping() {
        let mut tree = sample_tree();
        tree.tasks.clear();
        let now = 10 * 24 * 3_600_000_i64;
        let model_report = report("r-model", ReportSource::Model, now, Some("请确认风险"));
        let no_activity = report("r-idle", ReportSource::NoActivity, now - 3_600_000, None);
        let annotation = Annotation {
            id: "note-1".into(),
            conversation_id: "conv-1".into(),
            target: AnnotationTarget::Tree { tree: "tree-1".into() },
            text: "补充说明".into(),
            created_at: now - 4 * 3_600_000,
            reply: None,
            control: None,
        };
        let view = TimelineView {
            active_tree_id: Some("tree-1".into()),
            trees: vec![tree],
            annotations: vec![annotation],
            reports: vec![model_report, no_activity],
            error: None,
        };
        let mut state = TimelineUiState::new();
        let counts = state.chronicle_counts(&view);
        assert_eq!(counts.reports, 1, "默认隐藏无活动报告");
        assert_eq!(counts.discussions, 1);
        assert_eq!(no_activity_count(&view), 1);
        assert_eq!(TimelineUiState::chronicle_total(&view), 3);
        state.show_no_activity = true;
        assert_eq!(state.chronicle_counts(&view).reports, 2);
        state.chronicle_filter = ChronicleFilterUi::Reports;
        assert_eq!(state.chronicle_model(&view).entries.len(), 2);
        state.chronicle_filter = ChronicleFilterUi::Discussions;
        assert_eq!(state.chronicle_model(&view).entries.len(), 1);
        state.chronicle_filter = ChronicleFilterUi::All;
        let model = state.chronicle_model(&view);
        assert_eq!(model.entries.len(), 3);
        let groups = group_chronicle_by_day(&model.entries, now);
        assert!(!groups.is_empty());
        assert_eq!(groups.iter().map(|group| group.entries.len()).sum::<usize>(), 3);
    }

    #[test]
    fn pending_action_priority_control_and_detail_state() {
        let now = 100_000;
        let report1 = report("r1", ReportSource::Model, now - 10_000, Some("旧操作"));
        let report2 = report("r2", ReportSource::Model, now, Some("新操作"));
        let idle = report("r3", ReportSource::NoActivity, now + 10_000, Some("不应展示"));
        let pending = pending_action(&[report1, idle, report2]);
        assert_eq!(pending, Some(("r2".to_owned(), "新操作".to_owned())));
        assert_eq!(priority_label(Some(TaskPriority::P0)), "P0");
        assert_eq!(priority_label(None), "无");
        let annotation = Annotation {
            id: "note-1".into(),
            conversation_id: "conv-1".into(),
            target: AnnotationTarget::Tree { tree: "tree-1".into() },
            text: "请暂停".into(),
            created_at: 1,
            reply: None,
            control: Some(AnnotationControl {
                action: ControlAction::Pause,
                delivery: ControlDelivery::Sending,
                outcome: None,
            }),
        };
        assert_eq!(annotation_status_label(&annotation), "待确认");
        let mut replied = annotation.clone();
        replied.reply = Some(AnnotationReply { text: "已暂停".into(), created_at: 2 });
        replied.control.as_mut().unwrap().outcome = Some(just_workbench::task_timeline::ControlOutcome {
            status: ControlOutcomeStatus::Applied,
            at: 2,
        });
        assert_eq!(annotation_status_label(&replied), "已生效");
        let mut state = TimelineUiState::new();
        state.open_detail(TimelineDetail::Task { tree_id: "tree-1".into(), task_id: "a".into() });
        assert_eq!(
            state.detail,
            Some(TimelineDetail::Task { tree_id: "tree-1".into(), task_id: "a".into() })
        );
        assert!(state.close_overlay());
        assert!(state.detail.is_none());
        // 导入预览（DSH 格式）。
        let content = serde_json::json!({
            "format": "dsh-timeline-tree",
            "version": 1,
            "title": "导入计划",
            "tasks": [
                {"id": "a", "title": "任务A", "status": "active", "done": [1, 2], "note": "进行中"},
                {"id": "b", "title": "任务B", "status": "done", "done": [1, 1]}
            ]
        })
        .to_string();
        let preview = import_preview_from_text(&content).unwrap();
        assert_eq!(preview.preview.title, "导入计划");
        assert_eq!(preview.preview.task_count, 2);
        assert_eq!(preview.preview.active_leaves, 1);
        assert!(!preview.notify_agent);
    }

    #[test]
    fn parallel_lane_weight_share_and_display_labels() {
        let mut group = task("p", None, "并行阶段", TaskTimelineStatus::Active);
        group.mode = just_workbench::task_timeline::TimelineMode::Parallel;
        group.weight = 3.0;
        let mut a = task("a", Some("p"), "路一", TaskTimelineStatus::Active);
        a.weight = 1.0;
        let mut b = task("b", Some("p"), "路二", TaskTimelineStatus::Active);
        b.weight = 1.0;
        let tree = TimelineTree {
            id: "t".into(),
            conversation_id: "c".into(),
            title: "并行".into(),
            description: String::new(),
            tasks: vec![group, a, b],
            created_at: 1,
            updated_at: 1,
        };
        let layout = build_task_tree_layout(
            &tree,
            TaskFilter::All,
            CollapseMode::Stage,
            &HashSet::new(),
            &HashSet::new(),
        );
        let lanes: Vec<usize> = layout.rows.iter().filter_map(|row| row.parallel_lane).collect();
        assert_eq!(lanes, vec![1, 2]);
        assert!(
            layout
                .rows
                .iter()
                .filter(|row| row.parallel_lane.is_some())
                .all(|row| row.parallel_parent.as_deref() == Some("p"))
        );
        assert_eq!(TaskFilter::BlockedOrPaused.label_zh(), "阻塞/暂停");
        assert_eq!(CollapseMode::Stage.label_zh(), "主任务折叠");
        assert_eq!(ChronicleFilterUi::Reports.label_zh(), "周期报告");
        let _ = task_filter_counts(&tree.tasks);
    }
}
