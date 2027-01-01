//! # just-store
//!
//! Just Agent 的 SQLite 持久层与纯逻辑范围 / 覆盖规则（JA-02）。
//!
//! - [SqliteStore]：唯一持久化入口。open(path) 启用 WAL、foreign_keys=ON、
//!   busy_timeout=5000ms 并运行版本化 migration；提供 workspace、conversation、
//!   prompt preset、provider/model、capability、group/member、scope override、
//!   task、app_settings 的完整 CRUD。
//! - [resolve_effective] / [evaluate_override]：严格优先级的纯函数，也由
//!   SqliteStore 同名方法提供数据库版。
//! - 所有时间戳是 UTC 毫秒；所有写操作事务化；所有 SQL 绑定参数。
//! - provider 的 api_key_ref 只存 CredentialRef JSON 信封，不存明文。
//!
//! ```no_run
//! use just_store::SqliteStore;
//! # fn main() -> Result<(), just_contracts::ServiceError> {
//! let store = SqliteStore::open("just-agent.sqlite")?;
//! let ws = store.create_workspace("D:/work/demo", "Demo", true)?;
//! let conversation = store.new_conversation(Some(&ws.id), "新对话", Default::default())?;
//! let decision = store.resolve_effective("cap-1", Some(&ws.id))?;
//! println!("{} {:?}", decision.enabled, decision.source);
//! # let _ = conversation;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod scope;
pub mod store;

mod codec;
mod flow;
mod goal_rewind;
mod migrations;
pub mod timeline;

pub use flow::{FlowDelivery, FlowMapRecord, RESTART_INTERRUPTED_REASON};
pub use goal_rewind::{FileBaseline, FileCheckpoint, FileCheckpointEntry, FILE_CHECKPOINT_RETENTION};
pub use scope::{
    evaluate_override, resolve_effective, validate_scope, GroupEvaluation, OverrideEvaluation,
    OverrideTargetKind, ScopeOverride,
};
pub use store::{
    McpToolOverride, SchemaMigration, SqliteStore, VersionedAppSetting, BUSY_TIMEOUT_MS, SCHEMA_VERSION,
};
pub use subagent::SubagentRecord;
pub use timeline::{
    TimelineAnnotationRecord, TimelineReportRecord, TimelineTaskRecord, TimelineTreeRecord,
    MAX_TIMELINE_REPORTS, MAX_TIMELINE_TASKS, MAX_TIMELINE_TREES, TIMELINE_REPORT_RETENTION_MS,
};

mod subagent;
