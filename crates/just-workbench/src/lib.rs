//! Just Agent 工作台领域服务（JA-07）：任务计划、pi 事件时间线投影与侧边对话。
//!
//! 本 crate 不依赖 UI，也不修改 `just-store` / `just-pi` / `just-contracts`：
//!
//! * [`task::TaskService`]：基于 `SqliteStore` 的任务 CRUD，提供任务树、进度汇总、环检测与
//!   可订阅的变更事件；纯逻辑 [`task::build_task_forest`] / [`task::would_create_cycle`] 可单独测试。
//! * [`timeline::TimelineProjector`]：把 `just_pi::PiEvent` 序列 + 会话消息元数据投影成有序
//!   `TimelineEntry`（用户/助手消息、思考块、工具调用、文件改动、错误与轮次分组），支持全部/错误/文件
//!   筛选；纯内存、可丢弃后从事件日志重建，不写数据库、不复制消息全文。
//! * [`sidechat::SidechatService`]：从主对话的已完成消息/回合边界创建 `Sidechat` 来源的 `origin=Side`
//!   子会话，默认不出现在主对话列表；可通过可注入的 `SidechatForker` 调用 pi fork，并可保存为主会话。
//!
//! 界面接线由 `just-workbench-ui` 与 JA-12 负责；本 crate 不启动真实模型或子进程。
//!
//! # 示例
//!
//! ```rust,no_run
//! use just_store::SqliteStore;
//! use just_workbench::{NewTask, TaskService};
//!
//! let store = SqliteStore::open(":memory:").unwrap();
//! let conversation = store.new_conversation(None, "任务示例", Default::default()).unwrap();
//! let service = TaskService::new(store);
//! let events = service.subscribe();
//! let root = service.create(NewTask::new(&conversation.id, "准备发布")).unwrap();
//! let event = events.recv().unwrap();
//! assert_eq!(event.task_id, root.id);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod sidechat;
pub mod task;
pub mod task_timeline;
mod task_timeline_model;
pub mod timeline;

pub use just_contracts::{Task, TaskStatus, Timestamp};

pub use sidechat::{
    ForkRequest, ForkedSession, Sidechat, SidechatAnchor, SidechatForker, SidechatService, SidechatSource,
};
pub use task::{
    NewTask, ParentChange, TaskEvent, TaskEventKind, TaskNode, TaskPatch, TaskProgress, TaskService,
    build_task_forest, summarize_tasks, would_create_cycle,
};
pub use timeline::{
    TimelineActivity, TimelineCounts, TimelineDetails, TimelineEntry, TimelineEventInput, TimelineEventMeta,
    TimelineFilter, TimelinePhase, TimelineProjector, TimelineStatus, filter_timeline, project_timeline,
};
