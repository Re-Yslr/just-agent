//! JA-30：Goal 目标、Rewind 标记与文件检查点的持久化 API。
//!
//! - `goals`：每会话至多一行（`conversation_id` 主键），带修订号 CAS；`goal_history` append-only 审计。
//! - `rewind_markers`：append-only 回退标记（同一目标唯一，重复回退由唯一约束拒绝）。
//! - `file_tracking` / `file_blobs` / `file_checkpoints` / `file_checkpoint_entries`：局部追踪 +
//!   消息边界检查点 + 内容去重（SHA-256 十六进制由调用方计算），每会话保留最近 100 个检查点并清理
//!   不再被任何保留检查点或首次触碰基线引用的 blob。

use just_contracts::{
    Goal, GoalBlockReason, GoalHistoryEntry, GoalOperation, GoalPhase, RewindFileReport, RewindMarker,
    RewindMode, ServiceError, ServiceResult, Timestamp,
};
use rusqlite::{params, OptionalExtension, Transaction};

use crate::store::{db_error, SqliteStore};

/// 每个会话保留的最近文件检查点数（与 `just_contracts::MAX_REWIND_FILE_CHECKPOINTS` 一致）。
pub const FILE_CHECKPOINT_RETENTION: usize = 100;

/// 文件检查点中的一项文件状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCheckpointEntry {
    /// 相对工作区的规范路径（`/` 分隔）。
    pub path: String,
    /// 检查点时文件是否存在。
    pub exists: bool,
    /// 内容 blob 的 SHA-256 十六进制；存在但未备份（过大/读取失败）时为 None。
    pub blob_hash: Option<String>,
    /// 字节数（存在时有值）。
    pub size: Option<u64>,
}

/// 一个消息边界文件检查点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCheckpoint {
    /// 自增 id。
    pub id: u64,
    /// 所属会话。
    pub conversation_id: String,
    /// 会话内 1 起序号（保留最近 100 个）。
    pub sequence: u64,
    /// 对应的 Just 用户条目 id（该用户消息发送前捕获）。
    pub user_entry_id: String,
    /// 对应的 Just 回合 id。
    pub turn_id: u64,
    /// 捕获时间（UTC 毫秒）。
    pub created_at: Timestamp,
    /// 全部已追踪文件的检查点状态。
    pub entries: Vec<FileCheckpointEntry>,
}

/// 一个被编辑工具首次触碰的文件及其触碰前基线。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBaseline {
    /// 相对工作区的规范路径（`/` 分隔）。
    pub path: String,
    /// 首次触碰前文件是否存在。
    pub exists: bool,
    /// 首次触碰前内容 blob 的 SHA-256；存在但未备份时为 None。
    pub blob_hash: Option<String>,
    /// 首次触碰前字节数。
    pub size: Option<u64>,
    /// 首次触碰时间（UTC 毫秒）。
    pub first_touch_at: Timestamp,
}

fn operation_to_db(operation: GoalOperation) -> &'static str {
    match operation {
        GoalOperation::Create => "create",
        GoalOperation::Edit => "edit",
        GoalOperation::Pause => "pause",
        GoalOperation::Resume => "resume",
        GoalOperation::Complete => "complete",
        GoalOperation::Block => "block",
        GoalOperation::Clear => "clear",
        GoalOperation::RoundStarted => "round_started",
        GoalOperation::RoundRolledBack => "round_rolled_back",
        GoalOperation::Disarm => "disarm",
    }
}

fn operation_from_db(raw: &str) -> rusqlite::Result<GoalOperation> {
    match raw {
        "create" => Ok(GoalOperation::Create),
        "edit" => Ok(GoalOperation::Edit),
        "pause" => Ok(GoalOperation::Pause),
        "resume" => Ok(GoalOperation::Resume),
        "complete" => Ok(GoalOperation::Complete),
        "block" => Ok(GoalOperation::Block),
        "clear" => Ok(GoalOperation::Clear),
        "round_started" => Ok(GoalOperation::RoundStarted),
        "round_rolled_back" => Ok(GoalOperation::RoundRolledBack),
        "disarm" => Ok(GoalOperation::Disarm),
        other => Err(rusqlite::Error::InvalidColumnType(0, other.to_owned(), rusqlite::types::Type::Text)),
    }
}

fn phase_to_db(phase: GoalPhase) -> &'static str {
    match phase {
        GoalPhase::Active => "active",
        GoalPhase::Paused => "paused",
        GoalPhase::Blocked => "blocked",
        GoalPhase::Complete => "complete",
    }
}

fn phase_from_db(raw: &str) -> rusqlite::Result<GoalPhase> {
    match raw {
        "active" => Ok(GoalPhase::Active),
        "paused" => Ok(GoalPhase::Paused),
        "blocked" => Ok(GoalPhase::Blocked),
        "complete" => Ok(GoalPhase::Complete),
        other => Err(rusqlite::Error::InvalidColumnType(0, other.to_owned(), rusqlite::types::Type::Text)),
    }
}

fn mode_to_db(mode: RewindMode) -> &'static str {
    match mode {
        RewindMode::Conversation => "conversation",
        RewindMode::ConversationAndFiles => "conversation_and_files",
    }
}

fn mode_from_db(raw: &str) -> rusqlite::Result<RewindMode> {
    match raw {
        "conversation" => Ok(RewindMode::Conversation),
        "conversation_and_files" => Ok(RewindMode::ConversationAndFiles),
        other => Err(rusqlite::Error::InvalidColumnType(0, other.to_owned(), rusqlite::types::Type::Text)),
    }
}

fn to_i64(value: u64, context: &str) -> ServiceResult<i64> {
    i64::try_from(value).map_err(|_| ServiceError::invalid_input(format!("{context} 超出 SQLite 整数范围")))
}

fn encode_block_reason(reason: &Option<GoalBlockReason>) -> ServiceResult<Option<String>> {
    match reason {
        Some(reason) => serde_json::to_string(reason)
            .map(Some)
            .map_err(|err| ServiceError::internal(format!("序列化阻塞原因失败：{err}"))),
        None => Ok(None),
    }
}

fn decode_block_reason(raw: Option<String>) -> ServiceResult<Option<GoalBlockReason>> {
    match raw {
        Some(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| ServiceError::internal(format!("解析阻塞原因失败：{err}"))),
        None => Ok(None),
    }
}

const GOAL_COLUMNS: &str = "conversation_id, id, objective, phase, revision, rounds_started, max_rounds, \
                           blocked_reason_json, last_error, stop_reason, created_at, updated_at";

fn goal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Goal, Option<String>)> {
    let phase_raw: String = row.get(3)?;
    let blocked_raw: Option<String> = row.get(7)?;
    let goal = Goal {
        conversation_id: row.get(0)?,
        id: row.get(1)?,
        objective: row.get(2)?,
        phase: phase_from_db(&phase_raw)?,
        revision: row.get::<_, i64>(4)?.max(1) as u64,
        rounds_started: row.get::<_, i64>(5)?.max(0) as u32,
        max_rounds: row.get::<_, i64>(6)?.max(1) as u32,
        blocked_reason: None,
        last_error: row.get(8)?,
        stop_reason: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    };
    Ok((goal, blocked_raw))
}

fn read_goal_row(conn: &rusqlite::Connection, conversation_id: &str) -> ServiceResult<Option<Goal>> {
    let row = conn
        .query_row(
            &format!("SELECT {GOAL_COLUMNS} FROM goals WHERE conversation_id = ?1"),
            params![conversation_id],
            goal_from_row,
        )
        .optional()
        .map_err(|err| db_error("读取目标", err))?;
    match row {
        None => Ok(None),
        Some((mut goal, blocked_raw)) => {
            goal.blocked_reason = decode_block_reason(blocked_raw)?;
            Ok(Some(goal))
        }
    }
}

fn insert_goal_history(
    tx: &Transaction<'_>,
    conversation_id: &str,
    goal_id: &str,
    revision: u64,
    operation: GoalOperation,
    goal: Option<&Goal>,
    created_at: Timestamp,
) -> ServiceResult<()> {
    let snapshot = match goal {
        Some(goal) => Some(
            serde_json::to_string(goal)
                .map_err(|err| ServiceError::internal(format!("序列化目标审计快照失败：{err}")))?,
        ),
        None => None,
    };
    tx.execute(
        "INSERT INTO goal_history (conversation_id, goal_id, revision, operation, snapshot_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            conversation_id,
            goal_id,
            to_i64(revision, "目标修订号")?,
            operation_to_db(operation),
            snapshot,
            created_at,
        ],
    )
    .map_err(|err| db_error("写入目标审计", err))?;
    Ok(())
}

impl SqliteStore {
    /// 读取会话当前目标（无则 None）。
    pub fn get_goal(&self, conversation_id: &str) -> ServiceResult<Option<Goal>> {
        let conn = self.lock_conn()?;
        read_goal_row(&conn, conversation_id)
    }

    /// 插入一个新目标（每会话唯一；当前目标已 complete 时按 DSH 语义直接替换；rev 应为 1）并写入 `create` 审计。
    pub fn insert_goal(&self, goal: &Goal) -> ServiceResult<Goal> {
        let blocked = encode_block_reason(&goal.blocked_reason)?;
        self.with_tx(|tx| {
            let existing_phase: Option<String> = tx
                .query_row(
                    "SELECT phase FROM goals WHERE conversation_id = ?1",
                    params![goal.conversation_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| db_error("检查目标是否存在", err))?;
            match existing_phase.as_deref() {
                // DSH 语义：已完成的目标可直接被新目标替换（新 id / revision 1 / rounds 0）。
                Some("complete") => {
                    tx.execute(
                        "DELETE FROM goals WHERE conversation_id = ?1",
                        params![goal.conversation_id],
                    )
                    .map_err(|err| db_error("替换已完成目标", err))?;
                }
                Some(_) => {
                    return Err(ServiceError::conflict(format!(
                        "GOAL_ALREADY_EXISTS：会话 {} 已存在目标，请先编辑/暂停/完成/清空后再创建",
                        goal.conversation_id
                    )));
                }
                None => {}
            }
            tx.execute(
                "INSERT INTO goals (conversation_id, id, objective, phase, revision, rounds_started, max_rounds,
                 blocked_reason_json, last_error, stop_reason, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    goal.conversation_id,
                    goal.id,
                    goal.objective,
                    phase_to_db(goal.phase),
                    to_i64(goal.revision, "目标修订号")?,
                    i64::from(goal.rounds_started),
                    i64::from(goal.max_rounds),
                    blocked,
                    goal.last_error,
                    goal.stop_reason,
                    goal.created_at,
                    goal.updated_at,
                ],
            )
            .map_err(|err| db_error("写入目标", err))?;
            insert_goal_history(
                tx,
                &goal.conversation_id,
                &goal.id,
                goal.revision,
                GoalOperation::Create,
                Some(goal),
                goal.updated_at,
            )?;
            Ok(goal.clone())
        })
    }

    /// 以修订号 CAS 替换当前目标（`current.revision + 1 == goal.revision`）并写审计。
    pub fn replace_goal(&self, goal: &Goal, operation: GoalOperation) -> ServiceResult<Goal> {
        let blocked = encode_block_reason(&goal.blocked_reason)?;
        self.with_tx(|tx| {
            let current = read_goal_row(tx, &goal.conversation_id)?;
            let Some(current) = current else {
                return Err(ServiceError::not_found(format!(
                    "GOAL_NOT_FOUND：会话 {} 没有当前目标",
                    goal.conversation_id
                )));
            };
            if current.id != goal.id || current.revision + 1 != goal.revision {
                return Err(ServiceError::conflict(format!(
                    "GOAL_STALE_REVISION：目标修订不匹配（当前 {}@{}，提交 {}@{}）",
                    current.id, current.revision, goal.id, goal.revision
                )));
            }
            tx.execute(
                "UPDATE goals SET objective = ?1, phase = ?2, revision = ?3, rounds_started = ?4,
                 max_rounds = ?5, blocked_reason_json = ?6, last_error = ?7, stop_reason = ?8,
                 created_at = ?9, updated_at = ?10 WHERE conversation_id = ?11 AND id = ?12",
                params![
                    goal.objective,
                    phase_to_db(goal.phase),
                    to_i64(goal.revision, "目标修订号")?,
                    i64::from(goal.rounds_started),
                    i64::from(goal.max_rounds),
                    blocked,
                    goal.last_error,
                    goal.stop_reason,
                    goal.created_at,
                    goal.updated_at,
                    goal.conversation_id,
                    goal.id,
                ],
            )
            .map_err(|err| db_error("更新目标", err))?;
            insert_goal_history(
                tx,
                &goal.conversation_id,
                &goal.id,
                goal.revision,
                operation,
                Some(goal),
                goal.updated_at,
            )?;
            Ok(goal.clone())
        })
    }

    /// 更新自动回合计数（不改修订号）；`rounds_started` 不得越过 `max_rounds`。
    pub fn set_goal_rounds(
        &self,
        conversation_id: &str,
        goal_id: &str,
        revision: u64,
        rounds_started: u32,
        updated_at: Timestamp,
        operation: GoalOperation,
    ) -> ServiceResult<Goal> {
        self.with_tx(|tx| {
            let Some(mut current) = read_goal_row(tx, conversation_id)? else {
                return Err(ServiceError::not_found(format!(
                    "GOAL_NOT_FOUND：会话 {conversation_id} 没有当前目标"
                )));
            };
            if current.id != goal_id || current.revision != revision {
                return Err(ServiceError::conflict(format!(
                    "GOAL_STALE_REVISION：目标修订不匹配（当前 {}@{}，提交 {goal_id}@{revision}）",
                    current.id, current.revision
                )));
            }
            if rounds_started > current.max_rounds {
                return Err(ServiceError::invalid_input(format!(
                    "目标回合计数 {rounds_started} 不能超过上限 {}",
                    current.max_rounds
                )));
            }
            tx.execute(
                "UPDATE goals SET rounds_started = ?1, updated_at = ?2
                 WHERE conversation_id = ?3 AND id = ?4 AND revision = ?5",
                params![
                    i64::from(rounds_started),
                    updated_at,
                    conversation_id,
                    goal_id,
                    to_i64(revision, "目标修订号")?
                ],
            )
            .map_err(|err| db_error("更新目标回合计数", err))?;
            current.rounds_started = rounds_started;
            current.updated_at = updated_at;
            insert_goal_history(
                tx,
                conversation_id,
                goal_id,
                revision,
                operation,
                Some(&current),
                updated_at,
            )?;
            Ok(current)
        })
    }

    /// 只更新最近停止原因/错误（不改修订号、不写审计）。
    pub fn set_goal_stop_info(
        &self,
        conversation_id: &str,
        goal_id: &str,
        revision: u64,
        stop_reason: Option<&str>,
        last_error: Option<&str>,
        updated_at: Timestamp,
    ) -> ServiceResult<Goal> {
        self.with_tx(|tx| {
            let Some(mut current) = read_goal_row(tx, conversation_id)? else {
                return Err(ServiceError::not_found(format!(
                    "GOAL_NOT_FOUND：会话 {conversation_id} 没有当前目标"
                )));
            };
            if current.id != goal_id || current.revision != revision {
                return Err(ServiceError::conflict(format!(
                    "GOAL_STALE_REVISION：目标修订不匹配（当前 {}@{}，提交 {goal_id}@{revision}）",
                    current.id, current.revision
                )));
            }
            tx.execute(
                "UPDATE goals SET stop_reason = ?1, last_error = ?2, updated_at = ?3
                 WHERE conversation_id = ?4 AND id = ?5 AND revision = ?6",
                params![
                    stop_reason,
                    last_error,
                    updated_at,
                    conversation_id,
                    goal_id,
                    to_i64(revision, "目标修订号")?,
                ],
            )
            .map_err(|err| db_error("更新目标停止信息", err))?;
            current.stop_reason = stop_reason.map(str::to_owned);
            if last_error.is_some() {
                current.last_error = last_error.map(str::to_owned);
            }
            current.updated_at = updated_at;
            Ok(current)
        })
    }

    /// 清空当前目标（CAS）并写入带 `revision + 1` 的 clear 墓碑审计。
    pub fn clear_goal(
        &self,
        conversation_id: &str,
        goal_id: &str,
        expected_revision: u64,
        cleared_at: Timestamp,
    ) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let Some(current) = read_goal_row(tx, conversation_id)? else {
                return Err(ServiceError::not_found(format!(
                    "GOAL_NOT_FOUND：会话 {conversation_id} 没有当前目标"
                )));
            };
            if current.id != goal_id || current.revision != expected_revision {
                return Err(ServiceError::conflict(format!(
                    "GOAL_STALE_REVISION：目标修订不匹配（当前 {}@{}，提交 {goal_id}@{expected_revision}）",
                    current.id, current.revision
                )));
            }
            tx.execute(
                "DELETE FROM goals WHERE conversation_id = ?1 AND id = ?2 AND revision = ?3",
                params![conversation_id, goal_id, to_i64(expected_revision, "目标修订号")?],
            )
            .map_err(|err| db_error("清空目标", err))?;
            insert_goal_history(
                tx,
                conversation_id,
                goal_id,
                expected_revision + 1,
                GoalOperation::Clear,
                None,
                cleared_at,
            )?;
            Ok(())
        })
    }

    /// 目标审计历史（按 id 升序）。
    pub fn list_goal_history(&self, conversation_id: &str) -> ServiceResult<Vec<GoalHistoryEntry>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, goal_id, revision, operation, snapshot_json, created_at
                 FROM goal_history WHERE conversation_id = ?1 ORDER BY id ASC",
            )
            .map_err(|err| db_error("查询目标历史", err))?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                let op_raw: String = row.get(4)?;
                let snapshot: Option<String> = row.get(5)?;
                let operation = operation_from_db(&op_raw)?;
                let goal = match snapshot {
                    Some(text) => Some(serde_json::from_str::<Goal>(&text).map_err(|err| {
                        rusqlite::Error::FromSqlConversionFailure(
                            5,
                            rusqlite::types::Type::Text,
                            Box::new(err),
                        )
                    })?),
                    None => None,
                };
                Ok(GoalHistoryEntry {
                    id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    goal_id: row.get(2)?,
                    revision: row.get::<_, i64>(3)?.max(1) as u64,
                    operation,
                    goal,
                    created_at: row.get(6)?,
                })
            })
            .map_err(|err| db_error("查询目标历史", err))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| db_error("读取目标历史", err))?);
        }
        Ok(out)
    }

    // -------------------------------------------------------------------
    // Rewind markers
    // -------------------------------------------------------------------

    /// 追加一条回退标记（id 由数据库分配；同一会话同一目标唯一）。
    pub fn insert_rewind_marker(&self, marker: &RewindMarker) -> ServiceResult<RewindMarker> {
        let hidden_json = serde_json::to_string(&marker.hidden_entry_ids)
            .map_err(|err| ServiceError::internal(format!("序列化隐藏条目失败：{err}")))?;
        let turns_json = serde_json::to_string(&marker.hidden_turn_ids)
            .map_err(|err| ServiceError::internal(format!("序列化隐藏回合失败：{err}")))?;
        let files_json = serde_json::to_string(&marker.files)
            .map_err(|err| ServiceError::internal(format!("序列化文件恢复报告失败：{err}")))?;
        self.with_tx(|tx| {
            let result = tx.execute(
                "INSERT INTO rewind_markers (conversation_id, target_user_entry_id, target_pi_entry_id,
                 target_round_index, target_text, mode, hidden_entry_ids_json, hidden_turn_ids_json,
                 files_json, session_path_before, session_path_after, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    marker.conversation_id,
                    marker.target_user_entry_id,
                    marker.target_pi_entry_id,
                    i64::from(marker.target_round_index),
                    marker.target_text,
                    mode_to_db(marker.mode),
                    hidden_json,
                    turns_json,
                    files_json,
                    marker.session_path_before,
                    marker.session_path_after,
                    marker.created_at,
                ],
            );
            if let Err(err) = result {
                if let rusqlite::Error::SqliteFailure(inner, _) = &err {
                    if inner.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                        || inner.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
                    {
                        return Err(ServiceError::conflict(format!(
                            "REWIND_ALREADY_APPLIED：该用户消息已经回退过（{}）",
                            marker.target_user_entry_id
                        )));
                    }
                }
                return Err(db_error("写入回退标记", err));
            }
            let mut stored = marker.clone();
            stored.id = tx.last_insert_rowid() as u64;
            Ok(stored)
        })
    }

    /// 列出会话全部回退标记（append 顺序）。
    pub fn list_rewind_markers(&self, conversation_id: &str) -> ServiceResult<Vec<RewindMarker>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, target_user_entry_id, target_pi_entry_id, target_round_index,
                 target_text, mode, hidden_entry_ids_json, hidden_turn_ids_json, files_json,
                 session_path_before, session_path_after, created_at
                 FROM rewind_markers WHERE conversation_id = ?1 ORDER BY id ASC",
            )
            .map_err(|err| db_error("查询回退标记", err))?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                let mode_raw: String = row.get(6)?;
                let hidden_raw: String = row.get(7)?;
                let turns_raw: String = row.get(8)?;
                let files_raw: String = row.get(9)?;
                let mode = mode_from_db(&mode_raw)?;
                let hidden_entry_ids = serde_json::from_str::<Vec<String>>(&hidden_raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
                })?;
                let hidden_turn_ids = serde_json::from_str::<Vec<u64>>(&turns_raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(err))
                })?;
                let files = serde_json::from_str::<RewindFileReport>(&files_raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(err))
                })?;
                Ok(RewindMarker {
                    id: row.get::<_, i64>(0)?.max(0) as u64,
                    conversation_id: row.get(1)?,
                    target_user_entry_id: row.get(2)?,
                    target_pi_entry_id: row.get(3)?,
                    target_round_index: row.get::<_, i64>(4)?.max(1) as u32,
                    target_text: row.get(5)?,
                    mode,
                    hidden_entry_ids,
                    hidden_turn_ids,
                    files,
                    session_path_before: row.get(10)?,
                    session_path_after: row.get(11)?,
                    created_at: row.get(12)?,
                })
            })
            .map_err(|err| db_error("查询回退标记", err))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| db_error("读取回退标记", err))?);
        }
        Ok(out)
    }

    // -------------------------------------------------------------------
    // File checkpoints
    // -------------------------------------------------------------------

    /// 写入内容 blob（按 (会话, SHA-256) 去重；已存在时忽略）。
    pub fn put_file_blob(
        &self,
        conversation_id: &str,
        hash: &str,
        content: &[u8],
        created_at: Timestamp,
    ) -> ServiceResult<()> {
        if hash.len() != 64 {
            return Err(ServiceError::invalid_input("文件 blob 哈希必须是 64 位十六进制 SHA-256"));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR IGNORE INTO file_blobs (conversation_id, hash, content, size, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![conversation_id, hash, content, content.len() as i64, created_at],
        )
        .map_err(|err| db_error("写入文件检查点内容", err))?;
        Ok(())
    }

    /// 读取内容 blob。
    pub fn get_file_blob(&self, conversation_id: &str, hash: &str) -> ServiceResult<Option<Vec<u8>>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT content FROM file_blobs WHERE conversation_id = ?1 AND hash = ?2",
            params![conversation_id, hash],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(|err| db_error("读取文件检查点内容", err))
    }

    /// 会话当前 blob 数量（测试/清理诊断）。
    pub fn count_file_blobs(&self, conversation_id: &str) -> ServiceResult<u64> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM file_blobs WHERE conversation_id = ?1",
                params![conversation_id],
                |row| row.get(0),
            )
            .map_err(|err| db_error("统计文件 blob", err))?;
        Ok(count.max(0) as u64)
    }

    /// 列出会话全部已追踪文件基线（按 path 升序）。
    pub fn get_file_baselines(&self, conversation_id: &str) -> ServiceResult<Vec<FileBaseline>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT path, baseline_exists, baseline_blob, baseline_size, first_touch_at
                 FROM file_tracking WHERE conversation_id = ?1 ORDER BY path ASC",
            )
            .map_err(|err| db_error("查询文件基线", err))?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                Ok(FileBaseline {
                    path: row.get(0)?,
                    exists: row.get::<_, i64>(1)? != 0,
                    blob_hash: row.get(2)?,
                    size: row.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
                    first_touch_at: row.get(4)?,
                })
            })
            .map_err(|err| db_error("查询文件基线", err))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| db_error("读取文件基线", err))?);
        }
        Ok(out)
    }

    /// 读取单个文件基线。
    pub fn get_file_baseline(
        &self,
        conversation_id: &str,
        path: &str,
    ) -> ServiceResult<Option<FileBaseline>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT path, baseline_exists, baseline_blob, baseline_size, first_touch_at
             FROM file_tracking WHERE conversation_id = ?1 AND path = ?2",
            params![conversation_id, path],
            |row| {
                Ok(FileBaseline {
                    path: row.get(0)?,
                    exists: row.get::<_, i64>(1)? != 0,
                    blob_hash: row.get(2)?,
                    size: row.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
                    first_touch_at: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|err| db_error("读取文件基线", err))
    }

    /// 首次触碰时写入基线（若该路径已被追踪则保持原基线不变）；返回是否新插入。
    pub fn insert_file_baseline_if_absent(
        &self,
        conversation_id: &str,
        baseline: &FileBaseline,
    ) -> ServiceResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO file_tracking
                 (conversation_id, path, baseline_exists, baseline_blob, baseline_size, first_touch_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    conversation_id,
                    baseline.path,
                    if baseline.exists { 1_i64 } else { 0_i64 },
                    baseline.blob_hash,
                    baseline.size.map(|v| v as i64),
                    baseline.first_touch_at,
                ],
            )
            .map_err(|err| db_error("写入文件基线", err))?;
        Ok(changed == 1)
    }

    /// 为一条用户消息写入检查点（含条目），保留最近 100 个并清理无引用 blob。
    pub fn insert_file_checkpoint(
        &self,
        conversation_id: &str,
        user_entry_id: &str,
        turn_id: u64,
        created_at: Timestamp,
        entries: &[FileCheckpointEntry],
    ) -> ServiceResult<FileCheckpoint> {
        self.with_tx(|tx| {
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM file_checkpoints WHERE conversation_id = ?1 AND user_entry_id = ?2",
                    params![conversation_id, user_entry_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| db_error("检查文件检查点", err))?;
            if existing.is_some() {
                return Err(ServiceError::conflict(format!(
                    "文件检查点已存在：会话 {conversation_id} 用户条目 {user_entry_id}"
                )));
            }
            let next_seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sequence), 0) + 1 FROM file_checkpoints WHERE conversation_id = ?1",
                    params![conversation_id],
                    |row| row.get(0),
                )
                .map_err(|err| db_error("分配检查点序号", err))?;
            tx.execute(
                "INSERT INTO file_checkpoints (conversation_id, sequence, user_entry_id, turn_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![conversation_id, next_seq, user_entry_id, to_i64(turn_id, "回合号")?, created_at],
            )
            .map_err(|err| db_error("写入文件检查点", err))?;
            let checkpoint_id = tx.last_insert_rowid();
            for entry in entries {
                tx.execute(
                    "INSERT INTO file_checkpoint_entries (checkpoint_id, path, exists_flag, blob_hash, size)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        checkpoint_id,
                        entry.path,
                        if entry.exists { 1_i64 } else { 0_i64 },
                        entry.blob_hash,
                        entry.size.map(|v| v as i64),
                    ],
                )
                .map_err(|err| db_error("写入文件检查点条目", err))?;
            }
            // 保留最近 100 个：删除 sequence <= next_seq - 100 的检查点（级联删条目）。
            let cutoff = next_seq - FILE_CHECKPOINT_RETENTION as i64;
            if cutoff >= 1 {
                tx.execute(
                    "DELETE FROM file_checkpoints WHERE conversation_id = ?1 AND sequence <= ?2",
                    params![conversation_id, cutoff],
                )
                .map_err(|err| db_error("清理旧文件检查点", err))?;
            }
            tx.execute(
                "DELETE FROM file_blobs WHERE conversation_id = ?1 AND hash NOT IN (
                    SELECT e.blob_hash FROM file_checkpoint_entries e
                    JOIN file_checkpoints c ON c.id = e.checkpoint_id
                    WHERE c.conversation_id = ?1 AND e.blob_hash IS NOT NULL
                    UNION
                    SELECT baseline_blob FROM file_tracking
                    WHERE conversation_id = ?1 AND baseline_blob IS NOT NULL
                 )",
                params![conversation_id],
            )
            .map_err(|err| db_error("清理无引用文件 blob", err))?;
            Ok(FileCheckpoint {
                id: checkpoint_id as u64,
                conversation_id: conversation_id.to_owned(),
                sequence: next_seq as u64,
                user_entry_id: user_entry_id.to_owned(),
                turn_id,
                created_at,
                entries: entries.to_vec(),
            })
        })
    }

    /// 读取某用户消息对应的文件检查点（含条目）。
    pub fn get_file_checkpoint_for_user_entry(
        &self,
        conversation_id: &str,
        user_entry_id: &str,
    ) -> ServiceResult<Option<FileCheckpoint>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT id, conversation_id, sequence, user_entry_id, turn_id, created_at
                 FROM file_checkpoints WHERE conversation_id = ?1 AND user_entry_id = ?2",
                params![conversation_id, user_entry_id],
                |row| {
                    Ok(FileCheckpoint {
                        id: row.get::<_, i64>(0)?.max(0) as u64,
                        conversation_id: row.get(1)?,
                        sequence: row.get::<_, i64>(2)?.max(0) as u64,
                        user_entry_id: row.get(3)?,
                        turn_id: row.get::<_, i64>(4)?.max(0) as u64,
                        created_at: row.get(5)?,
                        entries: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(|err| db_error("读取文件检查点", err))?;
        let Some(mut checkpoint) = row else {
            return Ok(None);
        };
        checkpoint.entries = read_checkpoint_entries(&conn, checkpoint.id)?;
        Ok(Some(checkpoint))
    }

    /// 列出会话全部文件检查点（按 sequence 升序，含条目）。
    pub fn list_file_checkpoints(&self, conversation_id: &str) -> ServiceResult<Vec<FileCheckpoint>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, sequence, user_entry_id, turn_id, created_at
                 FROM file_checkpoints WHERE conversation_id = ?1 ORDER BY sequence ASC",
            )
            .map_err(|err| db_error("查询文件检查点", err))?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                Ok(FileCheckpoint {
                    id: row.get::<_, i64>(0)?.max(0) as u64,
                    conversation_id: row.get(1)?,
                    sequence: row.get::<_, i64>(2)?.max(0) as u64,
                    user_entry_id: row.get(3)?,
                    turn_id: row.get::<_, i64>(4)?.max(0) as u64,
                    created_at: row.get(5)?,
                    entries: Vec::new(),
                })
            })
            .map_err(|err| db_error("查询文件检查点", err))?;
        let mut out = Vec::new();
        for row in rows {
            let mut checkpoint = row.map_err(|err| db_error("读取文件检查点", err))?;
            checkpoint.entries = read_checkpoint_entries(&conn, checkpoint.id)?;
            out.push(checkpoint);
        }
        Ok(out)
    }
}

fn read_checkpoint_entries(
    conn: &rusqlite::Connection,
    checkpoint_id: u64,
) -> ServiceResult<Vec<FileCheckpointEntry>> {
    let mut stmt = conn
        .prepare(
            "SELECT path, exists_flag, blob_hash, size FROM file_checkpoint_entries
             WHERE checkpoint_id = ?1 ORDER BY path ASC",
        )
        .map_err(|err| db_error("查询文件检查点条目", err))?;
    let rows = stmt
        .query_map(params![checkpoint_id as i64], |row| {
            Ok(FileCheckpointEntry {
                path: row.get(0)?,
                exists: row.get::<_, i64>(1)? != 0,
                blob_hash: row.get(2)?,
                size: row.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
            })
        })
        .map_err(|err| db_error("查询文件检查点条目", err))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|err| db_error("读取文件检查点条目", err))?);
    }
    Ok(out)
}
