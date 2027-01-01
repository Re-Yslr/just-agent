//! 工作流持久化（JA-16）：地图、Run、检查点、投递与节点尝试投影。
//!
//! 设计取舍（参考成熟项目，只取适配本仓库的部分）：
//! - OpenCode 的 SQLite WAL + 独立 seq/顺序索引：SQLite 足够承载单机工作流历史，不引入额外的 JSONL 文件源；
//! - Codex 的“追加记录是事实、投影可重建”思路：检查点只追加不覆盖，Run/节点尝试/投递作为可查询投影；
//! - pi 的保留历史与不删除已完成结果：重复写入只返回已有记录，检查点 payload 完整保留；
//! - DSH 的崩溃恢复语义：重启只把遗留 Running 标为 Interrupted，已完成检查点保持不变，可继续读取。
//!
//! 所有写操作复用 [SqliteStore] 的同步 SQLite 事务；不包含 IO 调度、模型调用或异步数据库。

use std::collections::BTreeMap;

use just_contracts::{ServiceError, ServiceResult};
use just_flow_core::{
    AttemptId, Checkpoint, CheckpointKind, EdgeId, FlowRepository, NodeAttempt, NodeId, NodeRunState,
    NodeRunStatus, RoundId, Run, RunId, RunStatus, WorkflowDocument, SCHEMA_VERSION as GRAPH_SCHEMA_VERSION,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codec::{enum_from_db, enum_to_db};
use crate::store::{db_error, ensure_non_empty, ensure_workspace_exists, SqliteStore};

/// 应用重启后写入遗留 Running Run 的中文原因（已有原因保留）。
pub const RESTART_INTERRUPTED_REASON: &str = "应用重启：上次运行未完成，已标记为已中断，可继续";
const RESTART_ATTEMPT_ERROR: &str = "应用重启：节点尝试被中断，可继续";

/// 一张工作区地图的持久化记录（与 FlowRepository 的纯文档视图互补）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowMapRecord {
    /// 所属工作区 id（每个工作区恰有一张地图）。
    pub workspace_id: String,
    /// 从 SQLite 还原的 workflow 文档；document.revision 与 revision 同步。
    pub document: WorkflowDocument,
    /// 当前持久化 revision（从 0 开始，每次成功保存 +1）。
    pub revision: u64,
    /// 首次保存时间（UTC 毫秒）。
    pub created_at: i64,
    /// 最近保存时间（UTC 毫秒）。
    pub updated_at: i64,
}

/// 一次跨边/目标/attempt 的幂等投递记录。
///
/// target / edge_id / attempt_id 至少一个非空；同一个 (run_id, round_id) 下
/// 每个非空键分别唯一（目标投递、边投递、attempt 结果互不重复）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowDelivery {
    /// 所属 Run。
    pub run_id: RunId,
    /// 所属轮次；根轮次/无轮次为 None（存储中归一为空串）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 分发目标显示名（dispatch 目标投递的唯一键之一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// 原始边 id（边投递的唯一键之一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<EdgeId>,
    /// 稳定 attempt id（attempt 结果的唯一键之一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
    /// 可选来源或目标节点，便于恢复时定位。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    /// 完整投递载荷（FlowSignal / FlowValue / 任意 JSON），恢复时原样取回。
    pub payload: Value,
    /// 投递时间（UTC 毫秒，由调用方按稳定时钟提供）。
    pub created_at: i64,
}

impl FlowDelivery {
    /// 构造一次目标投递（dispatch 目标唯一键）；run_id 接受 RunId/&RunId/字符串。
    pub fn dispatch(
        run_id: impl AsRef<str>,
        round_id: Option<RoundId>,
        target: impl Into<String>,
        payload: Value,
        created_at: i64,
    ) -> Self {
        Self {
            run_id: RunId::from(run_id.as_ref()),
            round_id,
            target: Some(target.into()),
            edge_id: None,
            attempt_id: None,
            node_id: None,
            payload,
            created_at,
        }
    }

    /// 构造一次边投递（edge 唯一键）；id 接受 newtype/引用/字符串。
    pub fn edge(
        run_id: impl AsRef<str>,
        round_id: Option<RoundId>,
        edge_id: impl AsRef<str>,
        payload: Value,
        created_at: i64,
    ) -> Self {
        Self {
            run_id: RunId::from(run_id.as_ref()),
            round_id,
            target: None,
            edge_id: Some(EdgeId::from(edge_id.as_ref())),
            attempt_id: None,
            node_id: None,
            payload,
            created_at,
        }
    }

    /// 构造一次 attempt 结果投递（attempt 唯一键）；id 接受 newtype/引用/字符串。
    pub fn attempt(
        run_id: impl AsRef<str>,
        round_id: Option<RoundId>,
        attempt_id: impl AsRef<str>,
        node_id: Option<NodeId>,
        payload: Value,
        created_at: i64,
    ) -> Self {
        Self {
            run_id: RunId::from(run_id.as_ref()),
            round_id,
            target: None,
            edge_id: None,
            attempt_id: Some(AttemptId::from(attempt_id.as_ref())),
            node_id,
            payload,
            created_at,
        }
    }
}

// ---------------------------------------------------------------------------
// 基础转换 / JSON 校验
// ---------------------------------------------------------------------------

fn i64_to_u64(value: i64, field: &str) -> ServiceResult<u64> {
    u64::try_from(value).map_err(|_| ServiceError::invalid_input(format!("{field} 不能为负数")))
}

fn i64_to_u32(value: i64, field: &str) -> ServiceResult<u32> {
    u32::try_from(value).map_err(|_| ServiceError::invalid_input(format!("{field} 超出 u32 范围")))
}

fn ensure_optional_non_empty(value: Option<&str>, field: &str) -> ServiceResult<()> {
    if let Some(value) = value {
        if value.trim().is_empty() {
            return Err(ServiceError::invalid_input(format!("{field} 不能为空")));
        }
    }
    Ok(())
}

fn encode_json<T: Serialize>(value: &T, label: &str) -> ServiceResult<String> {
    serde_json::to_string(value).map_err(|e| ServiceError::internal(format!("序列化 {label} 失败：{e}")))
}

fn validate_document_schema(document: &WorkflowDocument, label: &str) -> ServiceResult<()> {
    if document.schema_version != GRAPH_SCHEMA_VERSION {
        return Err(ServiceError::invalid_input(format!(
            "{label}的 schema_version 不受支持：需要 {GRAPH_SCHEMA_VERSION}，实际 {}",
            document.schema_version
        )));
    }
    Ok(())
}

fn decode_document(raw: &str, label: &str) -> ServiceResult<WorkflowDocument> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| ServiceError::invalid_input(format!("{label} JSON 无效：{e}")))?;
    let schema_version = value.get("schema_version").and_then(Value::as_u64);
    if schema_version != Some(u64::from(GRAPH_SCHEMA_VERSION)) {
        let actual =
            value.get("schema_version").map(ToString::to_string).unwrap_or_else(|| "缺失".to_owned());
        return Err(ServiceError::invalid_input(format!(
            "{label}的 schema_version 不受支持：需要 {GRAPH_SCHEMA_VERSION}，实际 {actual}"
        )));
    }
    serde_json::from_value::<WorkflowDocument>(value)
        .map_err(|e| ServiceError::invalid_input(format!("{label}文档无效：{e}")))
}

// ---------------------------------------------------------------------------
// 地图仓库：load/save/delete/list
// ---------------------------------------------------------------------------

struct MapRow {
    workspace_id: String,
    document_json: String,
    revision: i64,
    created_at: i64,
    updated_at: i64,
}

fn map_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MapRow> {
    Ok(MapRow {
        workspace_id: row.get(0)?,
        document_json: row.get(1)?,
        revision: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

fn map_record_from_row(row: MapRow) -> ServiceResult<FlowMapRecord> {
    let revision = i64_to_u64(row.revision, "flow_maps.revision")?;
    let mut document = decode_document(&row.document_json, "工作流地图")?;
    document.revision = revision;
    Ok(FlowMapRecord {
        workspace_id: row.workspace_id,
        document,
        revision,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn get_map_row_conn(conn: &Connection, workspace_id: &str) -> ServiceResult<Option<MapRow>> {
    conn.query_row(
        "SELECT workspace_id, document_json, revision, created_at, updated_at
         FROM flow_maps WHERE workspace_id = ?1",
        params![workspace_id],
        map_row_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询工作流地图", e))
}

impl SqliteStore {
    /// 读取某工作区的地图记录；工作区不存在或尚未保存地图时返回 None。
    pub fn load_flow_map(&self, workspace_id: &str) -> ServiceResult<Option<FlowMapRecord>> {
        ensure_non_empty("工作区 id", workspace_id)?;
        let conn = self.lock_conn()?;
        let row = get_map_row_conn(&conn, workspace_id)?;
        row.map(map_record_from_row).transpose()
    }

    /// 乐观并发保存工作区地图；不存在按 revision 0 处理，成功返回新 revision。
    ///
    /// 不覆盖 revision 冲突的现有地图；保存前验证 document.schema_version 并校验 JSON
    /// 可还原为 [WorkflowDocument]。完整图语义仍由调用方用 validate_graph 校验。
    pub fn save_flow_map(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> ServiceResult<u64> {
        ensure_non_empty("工作区 id", workspace_id)?;
        validate_document_schema(document, "工作流地图")?;
        let new_revision = expected_revision
            .checked_add(1)
            .ok_or_else(|| ServiceError::conflict("工作流地图 revision 已达上限"))?;
        let expected_i64 = i64::try_from(expected_revision).map_err(|_| {
            ServiceError::conflict(format!(
                "工作流地图 revision 冲突：期望 {expected_revision} 超出可存储范围"
            ))
        })?;
        let new_revision_i64 = i64::try_from(new_revision)
            .map_err(|_| ServiceError::conflict("工作流地图 revision 已达上限"))?;
        let mut stored_document = document.clone();
        stored_document.revision = new_revision;
        let document_json = encode_json(&stored_document, "工作流地图")?;
        let now = self.now();
        self.with_tx(|tx| {
            ensure_workspace_exists(tx, workspace_id)?;
            let existing = get_map_row_conn(tx, workspace_id)?;
            let current_revision = existing.as_ref().map(|row| row.revision).unwrap_or(0);
            let current_display = i64_to_u64(current_revision, "flow_maps.revision")?;
            if current_revision != expected_i64 {
                return Err(ServiceError::conflict(format!(
                    "工作流地图 revision 冲突：期望 {expected_revision}，当前 {current_display}"
                )));
            }
            match existing {
                Some(_) => {
                    let changed = tx
                        .execute(
                            "UPDATE flow_maps
                             SET document_json = ?1, revision = ?2, updated_at = ?3
                             WHERE workspace_id = ?4 AND revision = ?5",
                            params![document_json, new_revision_i64, now, workspace_id, current_revision],
                        )
                        .map_err(|e| db_error("保存工作流地图", e))?;
                    if changed == 0 {
                        return Err(ServiceError::conflict(format!(
                            "工作流地图 revision 冲突：期望 {expected_revision}，地图已被其它写入修改"
                        )));
                    }
                }
                None => {
                    tx.execute(
                        "INSERT INTO flow_maps (workspace_id, document_json, revision, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![workspace_id, document_json, new_revision_i64, now],
                    )
                    .map_err(|e| db_error("创建工作流地图", e))?;
                }
            }
            Ok(new_revision)
        })
    }

    /// 按工作区 id 升序列出全部地图记录（每工作区恰一张）。
    pub fn list_flow_maps(&self) -> ServiceResult<Vec<FlowMapRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT workspace_id, document_json, revision, created_at, updated_at
                 FROM flow_maps ORDER BY workspace_id ASC",
            )
            .map_err(|e| db_error("列出工作流地图", e))?;
        let rows = stmt.query_map([], map_row_from_row).map_err(|e| db_error("列出工作流地图", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(map_record_from_row(row.map_err(|e| db_error("列出工作流地图", e))?)?);
        }
        Ok(out)
    }

    /// 删除某工作区的地图；不存在返回 NotFound。删除地图不删除历史 Run。
    pub fn delete_flow_map(&self, workspace_id: &str) -> ServiceResult<()> {
        ensure_non_empty("工作区 id", workspace_id)?;
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM flow_maps WHERE workspace_id = ?1", params![workspace_id])
                .map_err(|e| db_error("删除工作流地图", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 `{workspace_id}` 的工作流地图")));
            }
            Ok(())
        })
    }
}
// ---------------------------------------------------------------------------
// Run 仓库
// ---------------------------------------------------------------------------

const RUN_COLUMNS: &str =
    "id, workspace_id, snapshot_json, status, reason, round, max_rounds, created_at, updated_at, finished_at";

struct RunRow {
    id: String,
    workspace_id: String,
    snapshot_json: String,
    status: String,
    reason: Option<String>,
    round: i64,
    max_rounds: i64,
    created_at: i64,
    updated_at: i64,
    finished_at: Option<i64>,
}

fn run_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        snapshot_json: row.get(2)?,
        status: row.get(3)?,
        reason: row.get(4)?,
        round: row.get(5)?,
        max_rounds: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        finished_at: row.get(9)?,
    })
}

fn decode_run(row: RunRow) -> ServiceResult<Run> {
    let status: RunStatus =
        enum_from_db(&row.status, "flow_runs.status").map_err(|e| db_error("解析 Run 状态", e))?;
    let snapshot = decode_document(&row.snapshot_json, "Run 快照")?;
    let round = i64_to_u32(row.round, "flow_runs.round")?;
    let max_rounds = i64_to_u32(row.max_rounds, "flow_runs.max_rounds")?;
    Ok(Run {
        id: RunId::from(row.id),
        workspace_id: row.workspace_id,
        snapshot,
        status,
        reason: row.reason,
        round,
        max_rounds,
        created_at: row.created_at,
        updated_at: row.updated_at,
        finished_at: row.finished_at,
    })
}

fn get_run_row_conn(conn: &Connection, run_id: &str) -> ServiceResult<Option<RunRow>> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM flow_runs WHERE id = ?1"),
        params![run_id],
        run_row_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询 Run", e))
}

fn ensure_run_exists_conn(conn: &Connection, run_id: &str) -> ServiceResult<()> {
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM flow_runs WHERE id = ?1", params![run_id], |row| row.get(0))
        .optional()
        .map_err(|e| db_error("查询 Run", e))?;
    exists.map(|_| ()).ok_or_else(|| ServiceError::not_found(format!("找不到 Run `{run_id}`")))
}

fn can_transition_run(from: RunStatus, to: RunStatus) -> bool {
    if from == to {
        return true;
    }
    match from {
        RunStatus::Running => matches!(
            to,
            RunStatus::WaitingForUser
                | RunStatus::Paused
                | RunStatus::Interrupted
                | RunStatus::Completed
                | RunStatus::Stopped
        ),
        RunStatus::WaitingForUser => {
            matches!(to, RunStatus::Running | RunStatus::Paused | RunStatus::Interrupted | RunStatus::Stopped)
        }
        RunStatus::Paused => matches!(to, RunStatus::Running | RunStatus::Interrupted | RunStatus::Stopped),
        RunStatus::Interrupted => matches!(to, RunStatus::Running | RunStatus::Paused | RunStatus::Stopped),
        RunStatus::Completed | RunStatus::Stopped => false,
    }
}

impl SqliteStore {
    /// 原子创建 Run 并保存不可变快照；同一工作区（地图）已有活跃 Run 时返回 Conflict。
    pub fn create_run(&mut self, run: Run) -> ServiceResult<()> {
        ensure_non_empty("Run id", run.id.as_str())?;
        ensure_non_empty("Run 工作区 id", &run.workspace_id)?;
        validate_document_schema(&run.snapshot, "Run 快照")?;
        let snapshot_json = encode_json(&run.snapshot, "Run 快照")?;
        let status = enum_to_db(&run.status, "flow_runs.status")?;
        let round = i64::from(run.round);
        let max_rounds = i64::from(run.max_rounds);
        self.with_tx(|tx| {
            ensure_workspace_exists(tx, &run.workspace_id)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM flow_runs WHERE id = ?1",
                    params![run.id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| db_error("查询 Run", e))?;
            if exists.is_some() {
                return Err(ServiceError::conflict(format!("Run `{}` 已存在", run.id)));
            }
            if run.status.is_active() {
                let active: Option<String> = tx
                    .query_row(
                        "SELECT id FROM flow_runs
                         WHERE workspace_id = ?1
                           AND status IN ('running', 'waiting_for_user', 'paused', 'interrupted')
                         ORDER BY created_at DESC, id ASC LIMIT 1",
                        params![run.workspace_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| db_error("查询活跃 Run", e))?;
                if let Some(active_id) = active {
                    return Err(ServiceError::conflict(format!(
                        "工作区 `{}` 已有活跃 Run `{active_id}`；请先继续或停止它",
                        run.workspace_id
                    )));
                }
            }
            tx.execute(
                "INSERT INTO flow_runs
                    (id, workspace_id, snapshot_json, status, reason, round, max_rounds, created_at, updated_at, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    run.id.as_str(),
                    run.workspace_id,
                    snapshot_json,
                    status,
                    run.reason,
                    round,
                    max_rounds,
                    run.created_at,
                    run.updated_at,
                    run.finished_at
                ],
            )
            .map_err(|e| db_error("创建 Run", e))?;
            Ok(())
        })
    }

    /// 按 id 加载 Run（不存在返回 None）；快照 JSON 必须仍符合当前 schema_version。
    pub fn load_run(&self, run_id: &RunId) -> ServiceResult<Option<Run>> {
        let conn = self.lock_conn()?;
        let row = get_run_row_conn(&conn, run_id.as_str())?;
        row.map(decode_run).transpose()
    }

    /// 当前工作区的活跃 Run（Running/WaitingForUser/Paused/Interrupted）；没有则 None。
    pub fn active_run(&self, workspace_id: &str) -> ServiceResult<Option<Run>> {
        ensure_non_empty("工作区 id", workspace_id)?;
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM flow_runs
                     WHERE workspace_id = ?1
                       AND status IN ('running', 'waiting_for_user', 'paused', 'interrupted')
                     ORDER BY created_at DESC, id ASC LIMIT 1"
                ),
                params![workspace_id],
                run_row_from_row,
            )
            .optional()
            .map_err(|e| db_error("查询活跃 Run", e))?;
        row.map(decode_run).transpose()
    }

    /// 保存 Run 的最新状态/原因/轮次/结束时间；状态转换非法或 Run 不存在时报错。
    ///
    /// 快照、workspace_id 与 created_at 在创建后不可变，本方法不会覆盖它们（传入变更会被忽略）。
    pub fn save_run(&mut self, run: &Run) -> ServiceResult<()> {
        ensure_non_empty("Run id", run.id.as_str())?;
        ensure_non_empty("Run 工作区 id", &run.workspace_id)?;
        let status = enum_to_db(&run.status, "flow_runs.status")?;
        let round = i64::from(run.round);
        let max_rounds = i64::from(run.max_rounds);
        self.with_tx(|tx| {
            let existing = get_run_row_conn(tx, run.id.as_str())?
                .ok_or_else(|| ServiceError::not_found(format!("找不到 Run `{}`", run.id)))?;
            let existing_status: RunStatus = enum_from_db(&existing.status, "flow_runs.status")
                .map_err(|e| db_error("解析 Run 状态", e))?;
            if existing_status != run.status && !can_transition_run(existing_status, run.status) {
                return Err(ServiceError::conflict(format!(
                    "Run `{}` 状态不能从「{}」变为「{}」",
                    run.id,
                    existing_status.label_zh(),
                    run.status.label_zh()
                )));
            }
            tx.execute(
                "UPDATE flow_runs
                 SET status = ?1, reason = ?2, round = ?3, max_rounds = ?4, updated_at = ?5, finished_at = ?6
                 WHERE id = ?7",
                params![
                    status,
                    run.reason,
                    round,
                    max_rounds,
                    run.updated_at,
                    run.finished_at,
                    run.id.as_str()
                ],
            )
            .map_err(|e| db_error("保存 Run", e))?;
            Ok(())
        })
    }

    /// 按条件查询 Run 历史（created_at 降序、id 升序）；workspace_id 不存在时返回 NotFound。
    pub fn list_runs_filtered(
        &self,
        workspace_id: Option<&str>,
        status: Option<RunStatus>,
    ) -> ServiceResult<Vec<Run>> {
        if let Some(workspace_id) = workspace_id {
            ensure_non_empty("工作区 id", workspace_id)?;
        }
        let status_db = match status {
            Some(status) => Some(enum_to_db(&status, "flow_runs.status")?),
            None => None,
        };
        let conn = self.lock_conn()?;
        if let Some(workspace_id) = workspace_id {
            ensure_workspace_exists(&conn, workspace_id)?;
        }
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM flow_runs
                 WHERE (?1 IS NULL OR workspace_id = ?1)
                   AND (?2 IS NULL OR status = ?2)
                 ORDER BY created_at DESC, id ASC"
            ))
            .map_err(|e| db_error("列出 Run", e))?;
        let rows = stmt
            .query_map(params![workspace_id, status_db.as_deref()], run_row_from_row)
            .map_err(|e| db_error("列出 Run", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(decode_run(row.map_err(|e| db_error("列出 Run", e))?)?);
        }
        Ok(out)
    }

    /// 全部 Run 历史（按创建时间降序）。
    pub fn list_runs(&self) -> ServiceResult<Vec<Run>> {
        self.list_runs_filtered(None, None)
    }

    /// 某工作区/地图的全部 Run 历史（工作区不存在返回 NotFound）。
    pub fn list_runs_for_workspace(&self, workspace_id: &str) -> ServiceResult<Vec<Run>> {
        self.list_runs_filtered(Some(workspace_id), None)
    }

    /// 按状态查询全部 Run（按创建时间降序）。
    pub fn list_runs_by_status(&self, status: RunStatus) -> ServiceResult<Vec<Run>> {
        self.list_runs_filtered(None, Some(status))
    }

    /// 重启恢复：把遗留 Running Run 标为 Interrupted，把遗留 Running 节点尝试标为 Interrupted。
    ///
    /// 已完成检查点/快照/结果完全不改；已有 reason/error 保留，空则写入可继续的中文说明。
    /// SqliteStore::open 会自动调用；也可显式调用（幂等），返回本次被标记的 Run id。
    pub fn recover_interrupted_runs(&self) -> ServiceResult<Vec<RunId>> {
        let now = self.now();
        self.with_tx(|tx| {
            let ids: Vec<RunId> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM flow_runs WHERE status = 'running' ORDER BY created_at ASC, id ASC",
                    )
                    .map_err(|e| db_error("查询遗留 Running Run", e))?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(|e| db_error("查询遗留 Running Run", e))?;
                let mut ids = Vec::new();
                for row in rows {
                    ids.push(RunId::from(row.map_err(|e| db_error("查询遗留 Running Run", e))?));
                }
                ids
            };
            if !ids.is_empty() {
                tx.execute(
                    "UPDATE flow_runs
                     SET status = 'interrupted',
                         reason = CASE WHEN reason IS NULL OR trim(reason) = '' THEN ?1 ELSE reason END,
                         updated_at = ?2
                     WHERE status = 'running'",
                    params![RESTART_INTERRUPTED_REASON, now],
                )
                .map_err(|e| db_error("恢复遗留 Run", e))?;
            }
            tx.execute(
                "UPDATE flow_node_attempts
                 SET status = 'interrupted',
                     finished_at = COALESCE(finished_at, ?1),
                     error = CASE WHEN error IS NULL OR trim(error) = '' THEN ?2 ELSE error END
                 WHERE status = 'running'",
                params![now, RESTART_ATTEMPT_ERROR],
            )
            .map_err(|e| db_error("恢复遗留节点尝试", e))?;
            Ok(ids)
        })
    }
}
// ---------------------------------------------------------------------------
// 检查点
// ---------------------------------------------------------------------------

const CHECKPOINT_COLUMNS: &str =
    "run_id, sequence, kind, node_id, round_id, attempt_id, payload_json, created_at";

struct CheckpointRow {
    run_id: String,
    sequence: i64,
    kind: String,
    node_id: Option<String>,
    round_id: Option<String>,
    attempt_id: Option<String>,
    payload_json: String,
    created_at: i64,
}

fn checkpoint_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CheckpointRow> {
    Ok(CheckpointRow {
        run_id: row.get(0)?,
        sequence: row.get(1)?,
        kind: row.get(2)?,
        node_id: row.get(3)?,
        round_id: row.get(4)?,
        attempt_id: row.get(5)?,
        payload_json: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn decode_checkpoint(row: CheckpointRow) -> ServiceResult<Checkpoint> {
    let sequence = i64_to_u64(row.sequence, "flow_checkpoints.sequence")?;
    let kind: CheckpointKind =
        enum_from_db(&row.kind, "flow_checkpoints.kind").map_err(|e| db_error("解析检查点种类", e))?;
    let payload: Value = serde_json::from_str(&row.payload_json)
        .map_err(|e| ServiceError::invalid_input(format!("检查点 payload JSON 无效：{e}")))?;
    Ok(Checkpoint {
        run_id: RunId::from(row.run_id),
        sequence,
        kind,
        node_id: row.node_id.map(NodeId::from),
        round_id: row.round_id.map(RoundId::from),
        attempt_id: row.attempt_id.map(AttemptId::from),
        payload,
        created_at: row.created_at,
    })
}

fn get_checkpoint_for_attempt_conn(
    conn: &Connection,
    run_id: &str,
    kind: &str,
    attempt_id: &str,
) -> ServiceResult<Option<Checkpoint>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {CHECKPOINT_COLUMNS} FROM flow_checkpoints
                 WHERE run_id = ?1 AND kind = ?2 AND attempt_id = ?3"
            ),
            params![run_id, kind, attempt_id],
            checkpoint_row_from_row,
        )
        .optional()
        .map_err(|e| db_error("查询检查点", e))?;
    row.map(decode_checkpoint).transpose()
}

fn get_checkpoint_for_attempt_conn_for_run(
    conn: &Connection,
    checkpoint: &Checkpoint,
) -> ServiceResult<Option<Checkpoint>> {
    match &checkpoint.attempt_id {
        Some(attempt_id) => {
            let kind = enum_to_db(&checkpoint.kind, "flow_checkpoints.kind")?;
            get_checkpoint_for_attempt_conn(conn, checkpoint.run_id.as_str(), &kind, attempt_id.as_str())
        }
        None => Ok(None),
    }
}

fn insert_checkpoint_tx(conn: &Connection, checkpoint: &Checkpoint) -> ServiceResult<()> {
    ensure_non_empty("检查点 run_id", checkpoint.run_id.as_str())?;
    let sequence = i64::try_from(checkpoint.sequence)
        .map_err(|_| ServiceError::invalid_input("检查点 sequence 超出 SQLite 整数范围"))?;
    let kind = enum_to_db(&checkpoint.kind, "flow_checkpoints.kind")?;
    ensure_optional_non_empty(checkpoint.node_id.as_ref().map(NodeId::as_str), "检查点 node_id")?;
    ensure_optional_non_empty(checkpoint.round_id.as_ref().map(RoundId::as_str), "检查点 round_id")?;
    ensure_optional_non_empty(checkpoint.attempt_id.as_ref().map(AttemptId::as_str), "检查点 attempt_id")?;
    let payload_json = encode_json(&checkpoint.payload, "检查点 payload")?;
    ensure_run_exists_conn(conn, checkpoint.run_id.as_str())?;

    // 同一 (run_id, kind, attempt_id) 重复追加：成功且不新增、不覆盖既有结果。
    if get_checkpoint_for_attempt_conn_for_run(conn, checkpoint)?.is_some() {
        return Ok(());
    }
    let sequence_exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM flow_checkpoints WHERE run_id = ?1 AND sequence = ?2",
            params![checkpoint.run_id.as_str(), sequence],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| db_error("查询检查点序号", e))?;
    if sequence_exists.is_some() {
        return Err(ServiceError::conflict(format!(
            "Run `{}` 的检查点序号 {} 已存在",
            checkpoint.run_id, checkpoint.sequence
        )));
    }
    conn.execute(
        "INSERT INTO flow_checkpoints
            (run_id, sequence, kind, node_id, round_id, attempt_id, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            checkpoint.run_id.as_str(),
            sequence,
            kind,
            checkpoint.node_id.as_ref().map(NodeId::as_str),
            checkpoint.round_id.as_ref().map(RoundId::as_str),
            checkpoint.attempt_id.as_ref().map(AttemptId::as_str),
            payload_json,
            checkpoint.created_at
        ],
    )
    .map_err(|e| db_error("追加检查点", e))?;

    // 成功检查点在同一事务内投影节点尝试为 Completed；已完成结果本身不可覆盖。
    if let (Some(node_id), Some(attempt_id)) = (&checkpoint.node_id, &checkpoint.attempt_id) {
        let existing = get_node_attempt_conn(conn, attempt_id.as_str())?;
        let projected = match existing {
            Some(existing) => {
                if existing.run_id != checkpoint.run_id || existing.node_id != *node_id {
                    return Err(ServiceError::conflict(format!(
                        "attempt `{}` 已属于其他 Run 或节点，不能用于当前检查点投影",
                        attempt_id
                    )));
                }
                NodeAttempt {
                    attempt_id: attempt_id.clone(),
                    run_id: checkpoint.run_id.clone(),
                    node_id: node_id.clone(),
                    round_id: checkpoint.round_id.clone().or(existing.round_id),
                    status: NodeRunStatus::Completed,
                    started_at: existing.started_at,
                    finished_at: Some(checkpoint.created_at),
                    error: None,
                }
            }
            None => NodeAttempt {
                attempt_id: attempt_id.clone(),
                run_id: checkpoint.run_id.clone(),
                node_id: node_id.clone(),
                round_id: checkpoint.round_id.clone(),
                status: NodeRunStatus::Completed,
                started_at: checkpoint.created_at,
                finished_at: Some(checkpoint.created_at),
                error: None,
            },
        };
        upsert_node_attempt_conn(conn, &projected)?;
    }
    Ok(())
}

impl SqliteStore {
    /// 原子追加检查点并同步节点尝试投影；(run_id, kind, attempt_id) 重复时幂等成功且不覆盖。
    pub fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> ServiceResult<()> {
        self.with_tx(|tx| insert_checkpoint_tx(tx, &checkpoint))
    }

    /// 原子追加检查点 + 一组投递投影：任一写入失败整笔回滚（不出现半写）。
    ///
    /// 检查点重复仍幂等成功，并会补写尚不存在的投递；投递重复同样返回已有记录、不覆盖。
    pub fn append_checkpoint_with_projections(
        &mut self,
        checkpoint: Checkpoint,
        deliveries: Vec<FlowDelivery>,
    ) -> ServiceResult<()> {
        self.with_tx(|tx| {
            insert_checkpoint_tx(tx, &checkpoint)?;
            for delivery in &deliveries {
                if delivery.run_id != checkpoint.run_id {
                    return Err(ServiceError::invalid_input("批量写入的投递必须与检查点属于同一 Run"));
                }
                insert_delivery_conn(tx, delivery)?;
            }
            Ok(())
        })
    }

    /// 加载某 Run 的全部检查点（按 sequence 升序）；Run 不存在返回 NotFound。
    pub fn load_checkpoints(&self, run_id: &RunId) -> ServiceResult<Vec<Checkpoint>> {
        let conn = self.lock_conn()?;
        ensure_run_exists_conn(&conn, run_id.as_str())?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {CHECKPOINT_COLUMNS} FROM flow_checkpoints WHERE run_id = ?1 ORDER BY sequence ASC"
            ))
            .map_err(|e| db_error("加载检查点", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], checkpoint_row_from_row)
            .map_err(|e| db_error("加载检查点", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(decode_checkpoint(row.map_err(|e| db_error("加载检查点", e))?)?);
        }
        Ok(out)
    }

    /// 按幂等键 (run_id, kind, attempt_id) 查找已成功检查点；不存在返回 None。
    pub fn load_checkpoint_for_attempt(
        &self,
        run_id: &RunId,
        kind: CheckpointKind,
        attempt_id: &AttemptId,
    ) -> ServiceResult<Option<Checkpoint>> {
        ensure_non_empty("Run id", run_id.as_str())?;
        ensure_non_empty("attempt id", attempt_id.as_str())?;
        let kind = enum_to_db(&kind, "flow_checkpoints.kind")?;
        let conn = self.lock_conn()?;
        get_checkpoint_for_attempt_conn(&conn, run_id.as_str(), &kind, attempt_id.as_str())
    }
}
// ---------------------------------------------------------------------------
// 节点尝试投影
// ---------------------------------------------------------------------------

const NODE_ATTEMPT_COLUMNS: &str =
    "attempt_id, run_id, node_id, round_id, status, started_at, finished_at, error";

struct NodeAttemptRow {
    attempt_id: String,
    run_id: String,
    node_id: String,
    round_id: Option<String>,
    status: String,
    started_at: i64,
    finished_at: Option<i64>,
    error: Option<String>,
}

fn node_attempt_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NodeAttemptRow> {
    Ok(NodeAttemptRow {
        attempt_id: row.get(0)?,
        run_id: row.get(1)?,
        node_id: row.get(2)?,
        round_id: row.get(3)?,
        status: row.get(4)?,
        started_at: row.get(5)?,
        finished_at: row.get(6)?,
        error: row.get(7)?,
    })
}

fn decode_node_attempt(row: NodeAttemptRow) -> ServiceResult<NodeAttempt> {
    let status: NodeRunStatus = enum_from_db(&row.status, "flow_node_attempts.status")
        .map_err(|e| db_error("解析节点尝试状态", e))?;
    Ok(NodeAttempt {
        attempt_id: AttemptId::from(row.attempt_id),
        run_id: RunId::from(row.run_id),
        node_id: NodeId::from(row.node_id),
        round_id: row.round_id.map(RoundId::from),
        status,
        started_at: row.started_at,
        finished_at: row.finished_at,
        error: row.error,
    })
}

fn get_node_attempt_conn(conn: &Connection, attempt_id: &str) -> ServiceResult<Option<NodeAttempt>> {
    let row = conn
        .query_row(
            &format!("SELECT {NODE_ATTEMPT_COLUMNS} FROM flow_node_attempts WHERE attempt_id = ?1"),
            params![attempt_id],
            node_attempt_row_from_row,
        )
        .optional()
        .map_err(|e| db_error("查询节点尝试", e))?;
    row.map(decode_node_attempt).transpose()
}

fn upsert_node_attempt_conn(conn: &Connection, attempt: &NodeAttempt) -> ServiceResult<NodeAttempt> {
    ensure_non_empty("attempt id", attempt.attempt_id.as_str())?;
    ensure_non_empty("节点尝试 run_id", attempt.run_id.as_str())?;
    ensure_non_empty("节点尝试 node_id", attempt.node_id.as_str())?;
    ensure_optional_non_empty(attempt.round_id.as_ref().map(RoundId::as_str), "节点尝试 round_id")?;
    let status = enum_to_db(&attempt.status, "flow_node_attempts.status")?;
    ensure_run_exists_conn(conn, attempt.run_id.as_str())?;
    let existing = get_node_attempt_conn(conn, attempt.attempt_id.as_str())?;
    let had_existing = existing.is_some();
    let stored = match existing {
        Some(existing) => {
            if existing.run_id.as_str() != attempt.run_id.as_str()
                || existing.node_id.as_str() != attempt.node_id.as_str()
            {
                return Err(ServiceError::conflict(format!(
                    "attempt `{}` 已属于其他 Run 或节点",
                    attempt.attempt_id
                )));
            }
            NodeAttempt {
                attempt_id: attempt.attempt_id.clone(),
                run_id: attempt.run_id.clone(),
                node_id: attempt.node_id.clone(),
                round_id: attempt.round_id.clone().or(existing.round_id),
                status: attempt.status,
                started_at: existing.started_at,
                finished_at: attempt.finished_at,
                error: attempt.error.clone(),
            }
        }
        None => attempt.clone(),
    };
    let stored_status = enum_to_db(&stored.status, "flow_node_attempts.status")?;
    if had_existing {
        conn.execute(
            "UPDATE flow_node_attempts
             SET round_id = ?1, status = ?2, finished_at = ?3, error = ?4
             WHERE attempt_id = ?5",
            params![
                stored.round_id.as_ref().map(RoundId::as_str),
                stored_status,
                stored.finished_at,
                stored.error,
                stored.attempt_id.as_str()
            ],
        )
        .map_err(|e| db_error("更新节点尝试", e))?;
    } else {
        conn.execute(
            "INSERT INTO flow_node_attempts
                (attempt_id, run_id, node_id, round_id, status, started_at, finished_at, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                stored.attempt_id.as_str(),
                stored.run_id.as_str(),
                stored.node_id.as_str(),
                stored.round_id.as_ref().map(RoundId::as_str),
                status,
                stored.started_at,
                stored.finished_at,
                stored.error
            ],
        )
        .map_err(|e| db_error("写入节点尝试", e))?;
    }
    Ok(stored)
}

fn list_node_attempts_conn(conn: &Connection, run_id: &str) -> ServiceResult<Vec<NodeAttempt>> {
    ensure_run_exists_conn(conn, run_id)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {NODE_ATTEMPT_COLUMNS} FROM flow_node_attempts
             WHERE run_id = ?1 ORDER BY started_at ASC, attempt_id ASC"
        ))
        .map_err(|e| db_error("列出节点尝试", e))?;
    let rows = stmt
        .query_map(params![run_id], node_attempt_row_from_row)
        .map_err(|e| db_error("列出节点尝试", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(decode_node_attempt(row.map_err(|e| db_error("列出节点尝试", e))?)?);
    }
    Ok(out)
}

impl SqliteStore {
    /// 写入/更新节点尝试投影（按 attempt_id 幂等 upsert）；首次 started_at 保持不变。
    pub fn save_node_attempt(&mut self, attempt: &NodeAttempt) -> ServiceResult<NodeAttempt> {
        self.with_tx(|tx| upsert_node_attempt_conn(tx, attempt))
    }

    /// 按 attempt_id 读取节点尝试；不存在返回 None。
    pub fn load_node_attempt(&self, attempt_id: &AttemptId) -> ServiceResult<Option<NodeAttempt>> {
        let conn = self.lock_conn()?;
        get_node_attempt_conn(&conn, attempt_id.as_str())
    }

    /// 某 Run 的全部节点尝试（按 started_at、attempt_id 升序）。
    pub fn list_node_attempts(&self, run_id: &RunId) -> ServiceResult<Vec<NodeAttempt>> {
        let conn = self.lock_conn()?;
        list_node_attempts_conn(&conn, run_id.as_str())
    }

    /// 某 Run 每个节点的最新投影状态；Interrupted 表示该 Agent/节点尝试待继续。
    pub fn list_node_states(&self, run_id: &RunId) -> ServiceResult<Vec<NodeRunState>> {
        let conn = self.lock_conn()?;
        let attempts = list_node_attempts_conn(&conn, run_id.as_str())?;
        let mut latest: BTreeMap<NodeId, NodeAttempt> = BTreeMap::new();
        for attempt in attempts {
            latest.insert(attempt.node_id.clone(), attempt);
        }
        Ok(latest
            .into_values()
            .map(|attempt| NodeRunState {
                node_id: attempt.node_id,
                status: attempt.status,
                round_id: attempt.round_id,
                attempt_id: Some(attempt.attempt_id),
                detail: attempt.error,
            })
            .collect())
    }
}
// ---------------------------------------------------------------------------
// 投递
// ---------------------------------------------------------------------------

const DELIVERY_COLUMNS: &str =
    "run_id, round_id, target, edge_id, attempt_id, node_id, payload_json, created_at";

struct DeliveryRow {
    run_id: String,
    round_id: String,
    target: String,
    edge_id: String,
    attempt_id: String,
    node_id: Option<String>,
    payload_json: String,
    created_at: i64,
}

fn delivery_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRow> {
    Ok(DeliveryRow {
        run_id: row.get(0)?,
        round_id: row.get(1)?,
        target: row.get(2)?,
        edge_id: row.get(3)?,
        attempt_id: row.get(4)?,
        node_id: row.get(5)?,
        payload_json: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn decode_delivery(row: DeliveryRow) -> ServiceResult<FlowDelivery> {
    let payload: Value = serde_json::from_str(&row.payload_json)
        .map_err(|e| ServiceError::invalid_input(format!("投递 payload JSON 无效：{e}")))?;
    Ok(FlowDelivery {
        run_id: RunId::from(row.run_id),
        round_id: (!row.round_id.is_empty()).then(|| RoundId::from(row.round_id)),
        target: (!row.target.is_empty()).then_some(row.target),
        edge_id: (!row.edge_id.is_empty()).then(|| EdgeId::from(row.edge_id)),
        attempt_id: (!row.attempt_id.is_empty()).then(|| AttemptId::from(row.attempt_id)),
        node_id: row.node_id.map(NodeId::from),
        payload,
        created_at: row.created_at,
    })
}

fn validate_delivery(delivery: &FlowDelivery) -> ServiceResult<()> {
    ensure_non_empty("投递 run_id", delivery.run_id.as_str())?;
    ensure_optional_non_empty(delivery.round_id.as_ref().map(RoundId::as_str), "投递 round_id")?;
    ensure_optional_non_empty(delivery.edge_id.as_ref().map(EdgeId::as_str), "投递 edge_id")?;
    ensure_optional_non_empty(delivery.attempt_id.as_ref().map(AttemptId::as_str), "投递 attempt_id")?;
    ensure_optional_non_empty(delivery.node_id.as_ref().map(NodeId::as_str), "投递 node_id")?;
    if let Some(target) = &delivery.target {
        ensure_non_empty("投递 target", target)?;
    }
    if delivery.target.is_none() && delivery.edge_id.is_none() && delivery.attempt_id.is_none() {
        return Err(ServiceError::invalid_input("投递缺少唯一键：target、edge_id、attempt_id 至少一个非空"));
    }
    Ok(())
}

fn get_delivery_by_keys_conn(
    conn: &Connection,
    delivery: &FlowDelivery,
    round_id: &str,
    target: &str,
    edge_id: &str,
    attempt_id: &str,
) -> ServiceResult<Option<FlowDelivery>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {DELIVERY_COLUMNS} FROM flow_deliveries
                 WHERE run_id = ?1 AND round_id = ?2
                   AND ((?3 <> '' AND target = ?3)
                     OR (?4 <> '' AND edge_id = ?4)
                     OR (?5 <> '' AND attempt_id = ?5))
                 ORDER BY id ASC LIMIT 1"
            ),
            params![delivery.run_id.as_str(), round_id, target, edge_id, attempt_id],
            delivery_row_from_row,
        )
        .optional()
        .map_err(|e| db_error("查询投递", e))?;
    row.map(decode_delivery).transpose()
}

fn insert_delivery_conn(conn: &Connection, delivery: &FlowDelivery) -> ServiceResult<FlowDelivery> {
    validate_delivery(delivery)?;
    ensure_run_exists_conn(conn, delivery.run_id.as_str())?;
    let round_id = delivery.round_id.as_ref().map(RoundId::as_str).unwrap_or("");
    let target = delivery.target.as_deref().unwrap_or("");
    let edge_id = delivery.edge_id.as_ref().map(EdgeId::as_str).unwrap_or("");
    let attempt_id = delivery.attempt_id.as_ref().map(AttemptId::as_str).unwrap_or("");
    if let Some(existing) = get_delivery_by_keys_conn(conn, delivery, round_id, target, edge_id, attempt_id)?
    {
        return Ok(existing);
    }
    let payload_json = encode_json(&delivery.payload, "投递 payload")?;
    let result = conn.execute(
        "INSERT INTO flow_deliveries
            (run_id, round_id, target, edge_id, attempt_id, node_id, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            delivery.run_id.as_str(),
            round_id,
            target,
            edge_id,
            attempt_id,
            delivery.node_id.as_ref().map(NodeId::as_str),
            payload_json,
            delivery.created_at
        ],
    );
    if let Err(error) = result {
        if let Some(existing) =
            get_delivery_by_keys_conn(conn, delivery, round_id, target, edge_id, attempt_id)?
        {
            return Ok(existing);
        }
        return Err(db_error("写入投递", error));
    }
    Ok(delivery.clone())
}

impl SqliteStore {
    /// 幂等写入一条投递：同一 (run_id, round_id) 下目标/边/attempt 键重复时返回已有记录，不覆盖。
    pub fn save_delivery(&mut self, delivery: &FlowDelivery) -> ServiceResult<FlowDelivery> {
        self.with_tx(|tx| insert_delivery_conn(tx, delivery))
    }

    /// 某 Run 的全部投递记录（按 created_at、写入顺序升序）；Run 不存在返回 NotFound。
    pub fn list_deliveries(&self, run_id: &RunId) -> ServiceResult<Vec<FlowDelivery>> {
        let conn = self.lock_conn()?;
        ensure_run_exists_conn(&conn, run_id.as_str())?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {DELIVERY_COLUMNS} FROM flow_deliveries
                 WHERE run_id = ?1 ORDER BY created_at ASC, id ASC"
            ))
            .map_err(|e| db_error("列出投递", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], delivery_row_from_row)
            .map_err(|e| db_error("列出投递", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(decode_delivery(row.map_err(|e| db_error("列出投递", e))?)?);
        }
        Ok(out)
    }
    /// 判断某对话是否绑定为工作流会话：当前任一工作区地图，或仍活跃的 Run
    /// （running / waiting_for_user / paused / interrupted）的不可变图快照中，
    /// 存在 Agent 节点以该对话作为 `conversation_id`。
    ///
    /// 用于把工作流节点回合与 Goal 自动续跑隔离：工作流会话由 flow bridge 驱动，
    /// 不能被 Goal 自动回合抢占。只读查询，不修改任何数据；损坏的 JSON 行按未绑定处理。
    pub fn conversation_bound_to_workflow(&self, conversation_id: &str) -> ServiceResult<bool> {
        ensure_non_empty("对话 id", conversation_id)?;
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT document_json FROM flow_maps
                 UNION ALL
                 SELECT snapshot_json FROM flow_runs
                 WHERE status IN ('running', 'waiting_for_user', 'paused', 'interrupted')",
            )
            .map_err(|e| db_error("查询工作流对话绑定", e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| db_error("查询工作流对话绑定", e))?;
        for row in rows {
            let json = row.map_err(|e| db_error("读取工作流对话绑定", e))?;
            let Ok(document) = serde_json::from_str::<WorkflowDocument>(&json) else {
                continue;
            };
            if document
                .nodes
                .iter()
                .any(|node| node.conversation_id().is_some_and(|id| id.as_str() == conversation_id))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// FlowRepository 端口实现（与上述固有方法同语义）
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 加载某工作区地图（FlowRepository 端口方法；不存在返回 None）。
    pub fn load_graph(&self, workspace_id: &str) -> ServiceResult<Option<WorkflowDocument>> {
        self.load_flow_map(workspace_id).map(|record| record.map(|record| record.document))
    }

    /// 乐观并发保存地图（FlowRepository 端口方法；返回新 revision）。
    pub fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> ServiceResult<u64> {
        self.save_flow_map(workspace_id, expected_revision, document)
    }
}

impl FlowRepository for SqliteStore {
    fn load_graph(&self, workspace_id: &str) -> ServiceResult<Option<WorkflowDocument>> {
        SqliteStore::load_graph(self, workspace_id)
    }

    fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> ServiceResult<u64> {
        SqliteStore::save_graph(self, workspace_id, expected_revision, document)
    }

    fn load_run(&self, run_id: &RunId) -> ServiceResult<Option<Run>> {
        SqliteStore::load_run(self, run_id)
    }

    fn active_run(&self, workspace_id: &str) -> ServiceResult<Option<Run>> {
        SqliteStore::active_run(self, workspace_id)
    }

    fn create_run(&mut self, run: Run) -> ServiceResult<()> {
        SqliteStore::create_run(self, run)
    }

    fn save_run(&mut self, run: &Run) -> ServiceResult<()> {
        SqliteStore::save_run(self, run)
    }

    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> ServiceResult<()> {
        SqliteStore::append_checkpoint(self, checkpoint)
    }

    fn load_checkpoints(&self, run_id: &RunId) -> ServiceResult<Vec<Checkpoint>> {
        SqliteStore::load_checkpoints(self, run_id)
    }
}
