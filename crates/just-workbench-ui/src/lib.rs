//! Just Agent 工作台的三块 GPUI 视图（JA-07）：任务板、时间线与侧边对话。
//!
//! 全部文案为简体中文，样式只使用 `just_ui` 的主题 token、字体、Lucide 图标与基础组件；
//! 不直接访问数据库/pi/网络，用户意图通过 [`WorkbenchHost`] 回调交给宿主（JA-12 接线）。
//!
//! * [`TaskBoard`]：树形 / 看板切换、状态色、进度、添加、标题编辑、状态流转与刷新。
//! * [`Timeline`]：按轮次分组的时间轴、状态、全部/错误/文件筛选、思考块与轮次的折叠展开。
//! * [`SidechatPanel`]：对话气泡、真实可输入的中文文本输入框与「保存为主会话」按钮。
//!
//! 三个视图都可由 `cx.new` 创建并作为右侧 tabs 的子视图嵌入：
//!
//! ```ignore
//! use std::sync::Arc;
//! use gpui::App;
//! use just_workbench_ui::{TaskBoard, Timeline, SidechatPanel, WorkbenchHost};
//! use just_workbench::{Task, TimelineEntry};
//!
//! let host: Arc<dyn WorkbenchHost> = /* 宿主实现 */ todo!();
//! let board = cx.new(|_| TaskBoard::new("conv-1", Vec::<Task>::new()).with_host(host.clone()));
//! let timeline = cx.new(|_| Timeline::new(Vec::<TimelineEntry>::new()));
//! let sidechat = cx.new(|_| SidechatPanel::new("side-1", Vec::new()).with_host(host.clone()));
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod host;
mod sidechat_panel;
mod task_board;
mod task_timeline;
mod text_input;
mod timeline;

pub use host::{NoopWorkbenchHost, WorkbenchHost};
pub use sidechat_panel::{SidechatMessage, SidechatPanel, SidechatRole};
pub use task_board::{TaskBoard, TaskBoardMode};
pub use task_timeline::{
    ChronicleDayGroup, ChronicleFilterUi, CollapseMode, ImportPreviewState, NoopTaskTimelineHost, TaskFilter,
    TaskFilterCounts, TaskRow, TaskRowKind, TaskTimelineHost, TaskTimelineView, TaskTreeLayout,
    TimelineDetail, TimelineTab, TimelineUiState, annotation_status_label, build_task_tree_layout,
    group_chronicle_by_day, import_preview_from_text, no_activity_count, priority_label, task_filter_counts,
};
pub use timeline::Timeline;
