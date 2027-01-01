//! 任务时间线（JA-32）的持久化记录与 SQLite 读写。
//!
//! 领域校验与派生在 `just-workbench::task_timeline`；本模块只负责原子读写原始记录。

use just_contracts::{ServiceError, ServiceResult};
use rusqlite::{params, OptionalExtension};

use crate::store::{db_error, SqliteStore};

/// 旧任务迁移后生成的「历史任务」树标题。
pub const LEGACY_TASK_TREE_TITLE: &str = "历史任务";
/// 每会话最多保留的时间线树数量。
pub const MAX_TIMELINE_TREES: usize = 30;
/// 单棵时间线树最多任务数量。
pub const MAX_TIMELINE_TASKS: usize = 500;
/// 时间线报告保留时长（毫秒，7 天）。
pub const TIMELINE_REPORT_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// 每会话最多保留的时间线报告数量。
pub const MAX_TIMELINE_REPORTS: usize = 50_400;
/// 最近一次报告生成失败记录的 app setting 前缀。
pub const TIMELINE_REPORT_FAILURE_PREFIX: &str = "just-app.timeline.report_failure.";
/// 最近一次报告调度提示（如无模型/未接 runner 的跳过原因）的 app setting 前缀。
pub const TIMELINE_REPORT_NOTICE_PREFIX: &str = "just-app.timeline.report_notice.";

/// 一条时间线任务记录（与 `timeline_tasks` 表一一对应）。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineTaskRecord {
    /// 所属树 id。
    pub tree_id: String,
    /// 树内稳定任务 id（1–80 字符）。
    pub id: String,
    /// 父任务 id；根任务为空。
    pub parent_id: Option<String>,
    /// 任务标题。
    pub title: String,
    /// 任务范围说明。
    pub description: String,
    /// 六态字符串：pending/active/paused/blocked/done/retired。
    pub status: String,
    /// 已完成计数。
    pub done_completed: u32,
    /// 总计数（始终大于 0）。
    pub done_total: u32,
    /// 相对权重。
    pub weight: f64,
    /// 显式剩余毫秒。
    pub remaining_ms: Option<i64>,
    /// serial 或 parallel。
    pub mode: String,
    /// 简短结果/理由。
    pub note: String,
    /// 详细结果、证据与限制。
    pub details: String,
    /// 用户设置的优先级。
    pub priority: Option<String>,
    /// 修订历史 JSON。
    pub history_json: String,
    /// 创建时间（UTC 毫秒）。
    pub created_at: i64,
    /// 最近更新时间（UTC 毫秒）。
    pub updated_at: i64,
}

/// 一棵时间线树及其任务。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineTreeRecord {
    /// 树 id。
    pub id: String,
    /// 所属对话。
    pub conversation_id: String,
    /// 计划标题。
    pub title: String,
    /// 计划目标说明。
    pub description: String,
    /// 创建时间（UTC 毫秒）。
    pub created_at: i64,
    /// 最近更新时间（UTC 毫秒）。
    pub updated_at: i64,
    /// 任务列表（按插入顺序）。
    pub tasks: Vec<TimelineTaskRecord>,
}

/// 一条时间线讨论/请求记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineAnnotationRecord {
    /// 注释 id。
    pub id: String,
    /// 所属对话。
    pub conversation_id: String,
    /// tree、task 或 report。
    pub target_kind: String,
    /// 目标树 id。
    pub target_tree_id: Option<String>,
    /// 目标任务 id。
    pub target_task_id: Option<String>,
    /// 目标报告 id。
    pub target_report_id: Option<String>,
    /// 讨论正文。
    pub text: String,
    /// 创建时间（UTC 毫秒）。
    pub created_at: i64,
    /// 模型回复正文。
    pub reply_text: Option<String>,
    /// 模型回复时间。
    pub reply_created_at: Option<i64>,
    /// pause 或 resume。
    pub control_action: Option<String>,
    /// sending、accepted 或 unknown。
    pub control_delivery: Option<String>,
    /// 控制结果 JSON。
    pub control_outcome_json: Option<String>,
}

/// 一条周期报告记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineReportRecord {
    /// 报告 id。
    pub id: String,
    /// 所属对话。
    pub conversation_id: String,
    /// 关联树 id。
    pub tree_id: String,
    /// 报告层级（0=15m，1=1h，2=4h）。
    pub level: i64,
    /// 覆盖区间起点。
    pub start_ms: i64,
    /// 覆盖区间终点。
    pub end_ms: i64,
    /// 生成时间。
    pub created_at: i64,
    /// 周期策略 JSON。
    pub policy: String,
    /// 子报告 id JSON。
    pub children_json: String,
    /// model 或 no-activity。
    pub source: String,
    /// 覆盖的工具调用次数。
    pub tool_count: i64,
    /// 已覆盖水印。
    pub covered: i64,
    /// 上下文序号。
    pub context_seq: Option<i64>,
    /// 有效工作时长。
    pub work_ms: Option<i64>,
    /// 活动区间 JSON。
    pub ranges_json: String,
    /// 摘要 JSON。
    pub summary_json: String,
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineTaskRecord> {
    Ok(TimelineTaskRecord {
        tree_id: row.get(0)?,
        id: row.get(1)?,
        parent_id: row.get(2)?,
        title: row.get(3)?,
        description: row.get(4)?,
        status: row.get(5)?,
        done_completed: row.get::<_, i64>(6)?.max(0) as u32,
        done_total: row.get::<_, i64>(7)?.max(1) as u32,
        weight: row.get(8)?,
        remaining_ms: row.get(9)?,
        mode: row.get(10)?,
        note: row.get(11)?,
        details: row.get(12)?,
        priority: row.get(13)?,
        history_json: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
    })
}

fn annotation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineAnnotationRecord> {
    Ok(TimelineAnnotationRecord {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        target_kind: row.get(2)?,
        target_tree_id: row.get(3)?,
        target_task_id: row.get(4)?,
        target_report_id: row.get(5)?,
        text: row.get(6)?,
        created_at: row.get(7)?,
        reply_text: row.get(8)?,
        reply_created_at: row.get(9)?,
        control_action: row.get(10)?,
        control_delivery: row.get(11)?,
        control_outcome_json: row.get(12)?,
    })
}

fn report_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineReportRecord> {
    Ok(TimelineReportRecord {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        tree_id: row.get(2)?,
        level: row.get(3)?,
        start_ms: row.get(4)?,
        end_ms: row.get(5)?,
        created_at: row.get(6)?,
        policy: row.get(7)?,
        children_json: row.get(8)?,
        source: row.get(9)?,
        tool_count: row.get(10)?,
        covered: row.get(11)?,
        context_seq: row.get(12)?,
        work_ms: row.get(13)?,
        ranges_json: row.get(14)?,
        summary_json: row.get(15)?,
    })
}

fn ensure_conversation(conn: &rusqlite::Connection, conversation_id: &str) -> ServiceResult<()> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM conversations WHERE id = ?1", params![conversation_id], |row| row.get(0))
        .optional()
        .map_err(|e| db_error("检查时间线所属对话", e))?;
    found.map(|_| ()).ok_or_else(|| ServiceError::not_found(format!("找不到对话 {conversation_id}")))
}

fn insert_task(tx: &rusqlite::Transaction<'_>, task: &TimelineTaskRecord) -> ServiceResult<()> {
    tx.execute(
        "INSERT INTO timeline_tasks
            (tree_id, id, parent_id, title, description, status, done_completed, done_total,
             weight, remaining_ms, mode, note, details, priority, history_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            task.tree_id,
            task.id,
            task.parent_id,
            task.title,
            task.description,
            task.status,
            i64::from(task.done_completed),
            i64::from(task.done_total),
            task.weight,
            task.remaining_ms,
            task.mode,
            task.note,
            task.details,
            task.priority,
            task.history_json,
            task.created_at,
            task.updated_at,
        ],
    )
    .map_err(|e| db_error("写入时间线任务", e))?;
    Ok(())
}

impl SqliteStore {
    /// 某对话的全部时间线树（按创建顺序），每棵树带按插入顺序排列的任务。
    pub fn list_timeline_trees(&self, conversation_id: &str) -> ServiceResult<Vec<TimelineTreeRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, title, description, created_at, updated_at
                 FROM timeline_trees WHERE conversation_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(|e| db_error("查询时间线树", e))?;
        let rows = stmt
            .query_map(params![conversation_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(|e| db_error("查询时间线树", e))?;
        let mut trees = Vec::new();
        for row in rows {
            let (id, conversation_id, title, description, created_at, updated_at) =
                row.map_err(|e| db_error("读取时间线树", e))?;
            let mut tasks_stmt = conn
                .prepare(
                    "SELECT tree_id, id, parent_id, title, description, status, done_completed, done_total,
                            weight, remaining_ms, mode, note, details, priority, history_json, created_at, updated_at
                     FROM timeline_tasks WHERE tree_id = ?1 ORDER BY rowid ASC",
                )
                .map_err(|e| db_error("查询时间线任务", e))?;
            let task_rows = tasks_stmt
                .query_map(params![id], task_from_row)
                .map_err(|e| db_error("查询时间线任务", e))?;
            let mut tasks = Vec::new();
            for task in task_rows {
                tasks.push(task.map_err(|e| db_error("读取时间线任务", e))?);
            }
            trees.push(TimelineTreeRecord {
                id,
                conversation_id,
                title,
                description,
                created_at,
                updated_at,
                tasks,
            });
        }
        Ok(trees)
    }

    /// 读取会话当前的 active 时间线树 id。
    pub fn active_timeline_tree_id(&self, conversation_id: &str) -> ServiceResult<Option<String>> {
        let conn = self.lock_conn()?;
        let found: Option<Option<String>> = conn
            .query_row(
                "SELECT active_timeline_tree_id FROM conversations WHERE id = ?1",
                params![conversation_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("读取当前时间线计划", e))?;
        found.ok_or_else(|| ServiceError::not_found(format!("找不到对话 {conversation_id}")))
    }

    /// 设置会话当前选中的时间线树（None 表示清空）；树必须属于该会话。
    pub fn set_active_timeline_tree(
        &self,
        conversation_id: &str,
        tree_id: Option<&str>,
    ) -> ServiceResult<()> {
        self.with_tx(|tx| {
            ensure_conversation(tx, conversation_id)?;
            if let Some(tree_id) = tree_id {
                let owner: Option<String> = tx
                    .query_row(
                        "SELECT conversation_id FROM timeline_trees WHERE id = ?1",
                        params![tree_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| db_error("校验时间线计划归属", e))?;
                match owner {
                    Some(owner) if owner == conversation_id => {}
                    Some(_) => {
                        return Err(ServiceError::conflict("所选任务计划属于其他对话"));
                    }
                    None => return Err(ServiceError::not_found(format!("找不到任务计划 {tree_id}"))),
                }
            }
            tx.execute(
                "UPDATE conversations SET active_timeline_tree_id = ?2 WHERE id = ?1",
                params![conversation_id, tree_id],
            )
            .map_err(|e| db_error("保存当前时间线计划", e))?;
            Ok(())
        })
    }

    /// 原子写入一棵树及其全部任务（不存在则插入，存在则更新并整体替换任务）。
    pub fn save_timeline_tree(&self, tree: &TimelineTreeRecord) -> ServiceResult<()> {
        self.with_tx(|tx| {
            ensure_conversation(tx, &tree.conversation_id)?;
            tx.execute(
                "INSERT INTO timeline_trees (id, conversation_id, title, description, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    description = excluded.description,
                    updated_at = excluded.updated_at",
                params![
                    tree.id,
                    tree.conversation_id,
                    tree.title,
                    tree.description,
                    tree.created_at,
                    tree.updated_at
                ],
            )
            .map_err(|e| db_error("保存时间线树", e))?;
            tx.execute("DELETE FROM timeline_tasks WHERE tree_id = ?1", params![tree.id])
                .map_err(|e| db_error("替换时间线任务", e))?;
            for task in &tree.tasks {
                let mut task = task.clone();
                task.tree_id = tree.id.clone();
                insert_task(tx, &task)?;
            }
            Ok(())
        })
    }

    /// 在删除事务内校验计划归属并删除一棵时间线树；同时只清理指向该树的讨论。
    /// 若它是当前计划则自动选择最近创建的一棵剩余树（无则清空）。归属不符返回 conflict，不存在返回 not_found。
    pub fn delete_timeline_tree(&self, conversation_id: &str, tree_id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let owner: Option<String> = tx
                .query_row(
                    "SELECT conversation_id FROM timeline_trees WHERE id = ?1",
                    params![tree_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| db_error("查找待删除任务计划", e))?;
            match owner {
                Some(owner) if owner == conversation_id => {}
                Some(_) => return Err(ServiceError::conflict("所选任务计划属于其他对话")),
                None => return Err(ServiceError::not_found(format!("找不到任务计划 {tree_id}"))),
            }
            // task 讨论也必须限定 target_tree_id：任务 id 只在树内唯一，不能按 task_id 跨树清理。
            tx.execute(
                "DELETE FROM timeline_annotations WHERE conversation_id = ?1
                    AND (target_tree_id = ?2
                         OR (target_tree_id IS NULL AND target_task_id IN
                             (SELECT id FROM timeline_tasks WHERE tree_id = ?2)))",
                params![conversation_id, tree_id],
            )
            .map_err(|e| db_error("清理任务计划讨论", e))?;
            tx.execute("DELETE FROM timeline_trees WHERE id = ?1", params![tree_id])
                .map_err(|e| db_error("删除任务计划", e))?;
            let active: Option<String> = tx
                .query_row(
                    "SELECT active_timeline_tree_id FROM conversations WHERE id = ?1",
                    params![conversation_id],
                    |row| row.get(0),
                )
                .map_err(|e| db_error("读取当前任务计划", e))?;
            if active.as_deref() == Some(tree_id) {
                let next: Option<String> = tx
                    .query_row(
                        "SELECT id FROM timeline_trees WHERE conversation_id = ?1
                         ORDER BY created_at DESC, rowid DESC LIMIT 1",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| db_error("选择下一任务计划", e))?;
                tx.execute(
                    "UPDATE conversations SET active_timeline_tree_id = ?2 WHERE id = ?1",
                    params![conversation_id, next],
                )
                .map_err(|e| db_error("更新当前任务计划", e))?;
            }
            Ok(())
        })
    }

    /// 某对话的全部讨论（按创建顺序）。
    pub fn list_timeline_annotations(
        &self,
        conversation_id: &str,
    ) -> ServiceResult<Vec<TimelineAnnotationRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, target_kind, target_tree_id, target_task_id, target_report_id,
                        text, created_at, reply_text, reply_created_at, control_action, control_delivery,
                        control_outcome_json
                 FROM timeline_annotations WHERE conversation_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(|e| db_error("查询时间线讨论", e))?;
        let rows = stmt
            .query_map(params![conversation_id], annotation_from_row)
            .map_err(|e| db_error("查询时间线讨论", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("读取时间线讨论", e))?);
        }
        Ok(out)
    }

    /// 按 id 取一条讨论。
    pub fn get_timeline_annotation(&self, id: &str) -> ServiceResult<TimelineAnnotationRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, conversation_id, target_kind, target_tree_id, target_task_id, target_report_id,
                    text, created_at, reply_text, reply_created_at, control_action, control_delivery,
                    control_outcome_json
             FROM timeline_annotations WHERE id = ?1",
            params![id],
            annotation_from_row,
        )
        .optional()
        .map_err(|e| db_error("读取时间线讨论", e))?
        .ok_or_else(|| ServiceError::not_found(format!("找不到讨论 {id}")))
    }

    /// 写入或整体更新一条讨论。
    pub fn save_timeline_annotation(&self, annotation: &TimelineAnnotationRecord) -> ServiceResult<()> {
        self.with_tx(|tx| {
            ensure_conversation(tx, &annotation.conversation_id)?;
            tx.execute(
                "INSERT INTO timeline_annotations
                    (id, conversation_id, target_kind, target_tree_id, target_task_id, target_report_id,
                     text, created_at, reply_text, reply_created_at, control_action, control_delivery,
                     control_outcome_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                    text = excluded.text,
                    reply_text = excluded.reply_text,
                    reply_created_at = excluded.reply_created_at,
                    control_action = excluded.control_action,
                    control_delivery = excluded.control_delivery,
                    control_outcome_json = excluded.control_outcome_json",
                params![
                    annotation.id,
                    annotation.conversation_id,
                    annotation.target_kind,
                    annotation.target_tree_id,
                    annotation.target_task_id,
                    annotation.target_report_id,
                    annotation.text,
                    annotation.created_at,
                    annotation.reply_text,
                    annotation.reply_created_at,
                    annotation.control_action,
                    annotation.control_delivery,
                    annotation.control_outcome_json,
                ],
            )
            .map_err(|e| db_error("保存时间线讨论", e))?;
            Ok(())
        })
    }

    /// 某对话的全部报告（按 end_ms、created_at、id 升序）。
    pub fn list_timeline_reports(&self, conversation_id: &str) -> ServiceResult<Vec<TimelineReportRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, conversation_id, tree_id, level, start_ms, end_ms, created_at, policy,
                        children_json, source, tool_count, covered, context_seq, work_ms, ranges_json, summary_json
                 FROM timeline_reports WHERE conversation_id = ?1
                 ORDER BY end_ms ASC, created_at ASC, id ASC",
            )
            .map_err(|e| db_error("查询时间线报告", e))?;
        let rows = stmt
            .query_map(params![conversation_id], report_from_row)
            .map_err(|e| db_error("查询时间线报告", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("读取时间线报告", e))?);
        }
        Ok(out)
    }

    /// 按 id 取一条报告。
    pub fn get_timeline_report(&self, id: &str) -> ServiceResult<TimelineReportRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, conversation_id, tree_id, level, start_ms, end_ms, created_at, policy,
                    children_json, source, tool_count, covered, context_seq, work_ms, ranges_json, summary_json
             FROM timeline_reports WHERE id = ?1",
            params![id],
            report_from_row,
        )
        .optional()
        .map_err(|e| db_error("读取时间线报告", e))?
        .ok_or_else(|| ServiceError::not_found(format!("找不到时间线报告 {id}")))
    }

    /// 写入一条报告。
    pub fn insert_timeline_report(&self, report: &TimelineReportRecord) -> ServiceResult<()> {
        self.with_tx(|tx| {
            ensure_conversation(tx, &report.conversation_id)?;
            tx.execute(
                "INSERT INTO timeline_reports
                    (id, conversation_id, tree_id, level, start_ms, end_ms, created_at, policy,
                     children_json, source, tool_count, covered, context_seq, work_ms, ranges_json, summary_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    report.id,
                    report.conversation_id,
                    report.tree_id,
                    report.level,
                    report.start_ms,
                    report.end_ms,
                    report.created_at,
                    report.policy,
                    report.children_json,
                    report.source,
                    report.tool_count,
                    report.covered,
                    report.context_seq,
                    report.work_ms,
                    report.ranges_json,
                    report.summary_json,
                ],
            )
            .map_err(|e| db_error("写入时间线报告", e))?;
            Ok(())
        })
    }

    /// 按默认 7 天与 50,400 条上限裁剪某对话的报告，返回删除数量。
    pub fn prune_timeline_reports(&self, conversation_id: &str, now_ms: i64) -> ServiceResult<usize> {
        self.prune_timeline_reports_with(
            conversation_id,
            now_ms,
            TIMELINE_REPORT_RETENTION_MS,
            MAX_TIMELINE_REPORTS,
        )
    }

    /// 按指定保留时长与条数上限裁剪某对话的报告，返回删除数量。
    /// 先删 end_ms 早于 now_ms - retention_ms 的报告，再按 end_ms/created_at/id 保留最新 max_reports 条。
    pub fn prune_timeline_reports_with(
        &self,
        conversation_id: &str,
        now_ms: i64,
        retention_ms: i64,
        max_reports: usize,
    ) -> ServiceResult<usize> {
        if max_reports == 0 {
            return self.with_tx(|tx| {
                tx.execute(
                    "DELETE FROM timeline_reports WHERE conversation_id = ?1",
                    params![conversation_id],
                )
                .map_err(|e| db_error("裁剪超限时间线报告", e))
            });
        }
        self.with_tx(|tx| {
            let cutoff = now_ms.saturating_sub(retention_ms.max(0));
            let mut removed = tx
                .execute(
                    "DELETE FROM timeline_reports WHERE conversation_id = ?1 AND end_ms < ?2",
                    params![conversation_id, cutoff],
                )
                .map_err(|e| db_error("裁剪过期时间线报告", e))?;
            let keep = i64::try_from(max_reports).unwrap_or(i64::MAX);
            let overflow = tx
                .execute(
                    "DELETE FROM timeline_reports WHERE id IN (
                        SELECT id FROM timeline_reports WHERE conversation_id = ?1
                        ORDER BY end_ms ASC, created_at ASC, id ASC
                        LIMIT MAX(0, (SELECT COUNT(*) FROM timeline_reports WHERE conversation_id = ?1) - ?2)
                    )",
                    params![conversation_id, keep],
                )
                .map_err(|e| db_error("裁剪超限时间线报告", e))?;
            removed += overflow;
            Ok(removed)
        })
    }

    /// 记录最近一次报告生成失败（持久化在 app_settings，供 UI Notice 读取）。
    pub fn set_timeline_report_failure(
        &self,
        conversation_id: &str,
        message: &str,
        at_ms: i64,
    ) -> ServiceResult<()> {
        let key = format!("{TIMELINE_REPORT_FAILURE_PREFIX}{conversation_id}");
        let value = serde_json::json!({ "message": message, "at": at_ms }).to_string();
        self.set_app_setting(&key, &value)?;
        Ok(())
    }

    /// 清除报告失败记录（例如之后成功生成了一份报告）。
    pub fn clear_timeline_report_failure(&self, conversation_id: &str) -> ServiceResult<()> {
        let key = format!("{TIMELINE_REPORT_FAILURE_PREFIX}{conversation_id}");
        match self.delete_app_setting(&key) {
            Ok(()) => Ok(()),
            Err(ServiceError::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// 读取最近一次报告失败消息。
    pub fn timeline_report_failure(&self, conversation_id: &str) -> ServiceResult<Option<String>> {
        self.timeline_report_message(TIMELINE_REPORT_FAILURE_PREFIX, conversation_id)
    }

    /// 记录报告调度提示（skip NoModel 等非失败提示），不占用 failure 记录。
    pub fn set_timeline_report_notice(
        &self,
        conversation_id: &str,
        message: &str,
        at_ms: i64,
    ) -> ServiceResult<()> {
        let key = format!("{TIMELINE_REPORT_NOTICE_PREFIX}{conversation_id}");
        let value = serde_json::json!({ "message": message, "at": at_ms }).to_string();
        self.set_app_setting(&key, &value)?;
        Ok(())
    }

    /// 清除报告调度提示。
    pub fn clear_timeline_report_notice(&self, conversation_id: &str) -> ServiceResult<()> {
        let key = format!("{TIMELINE_REPORT_NOTICE_PREFIX}{conversation_id}");
        match self.delete_app_setting(&key) {
            Ok(()) => Ok(()),
            Err(ServiceError::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// 读取最近一次报告调度提示（无则 None）。
    pub fn timeline_report_notice(&self, conversation_id: &str) -> ServiceResult<Option<String>> {
        self.timeline_report_message(TIMELINE_REPORT_NOTICE_PREFIX, conversation_id)
    }

    fn timeline_report_message(&self, prefix: &str, conversation_id: &str) -> ServiceResult<Option<String>> {
        let key = format!("{prefix}{conversation_id}");
        let Some(setting) = self.get_app_setting_optional(&key)? else {
            return Ok(None);
        };
        let value: serde_json::Value = serde_json::from_str(&setting.value)
            .map_err(|e| ServiceError::internal(format!("时间线报告记录损坏：{e}")))?;
        Ok(value.get("message").and_then(|v| v.as_str()).map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(tree_id: &str, id: &str, parent: Option<&str>) -> TimelineTaskRecord {
        TimelineTaskRecord {
            tree_id: tree_id.to_owned(),
            id: id.to_owned(),
            parent_id: parent.map(str::to_owned),
            title: format!("任务 {id}"),
            description: String::new(),
            status: "pending".to_owned(),
            done_completed: 0,
            done_total: 1,
            weight: 1.0,
            remaining_ms: None,
            mode: "serial".to_owned(),
            note: String::new(),
            details: String::new(),
            priority: None,
            history_json: "[]".to_owned(),
            created_at: 1_000,
            updated_at: 2_000,
        }
    }

    fn tree(conversation_id: &str, id: &str, tasks: Vec<TimelineTaskRecord>) -> TimelineTreeRecord {
        TimelineTreeRecord {
            id: id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            title: format!("计划 {id}"),
            description: String::new(),
            created_at: 1_000,
            updated_at: 2_000,
            tasks,
        }
    }

    fn annotation(
        conversation_id: &str,
        id: &str,
        tree_id: &str,
        task_id: Option<&str>,
    ) -> TimelineAnnotationRecord {
        TimelineAnnotationRecord {
            id: id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            target_kind: if task_id.is_some() { "task" } else { "tree" }.to_owned(),
            target_tree_id: Some(tree_id.to_owned()),
            target_task_id: task_id.map(str::to_owned),
            target_report_id: None,
            text: format!("讨论 {id}"),
            created_at: 3_000,
            reply_text: None,
            reply_created_at: None,
            control_action: None,
            control_delivery: None,
            control_outcome_json: None,
        }
    }

    fn report(conversation_id: &str, id: &str, end_ms: i64) -> TimelineReportRecord {
        TimelineReportRecord {
            id: id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            tree_id: "tree-1".to_owned(),
            level: 0,
            start_ms: end_ms - 1_000,
            end_ms,
            created_at: end_ms,
            policy: "[900000,4,4]".to_owned(),
            children_json: "[]".to_owned(),
            source: "model".to_owned(),
            tool_count: 1,
            covered: 1,
            context_seq: Some(1),
            work_ms: Some(1_000),
            ranges_json: "[]".to_owned(),
            summary_json: r#"{"progress":["进展"],"uncertainties":[],"userActions":[]}"#.to_owned(),
        }
    }

    #[test]
    fn delete_tree_checks_ownership_in_tx_and_keeps_other_tree_task_discussions() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv_a = store.new_conversation(None, "会话 A", Default::default()).unwrap().id;
        let conv_b = store.new_conversation(None, "会话 B", Default::default()).unwrap().id;
        for (conv, tree_id, title) in
            [(&conv_a, "tree-a1", "A 计划1"), (&conv_a, "tree-a2", "A 计划2"), (&conv_b, "tree-b", "B 计划")]
        {
            let mut record =
                tree(conv, tree_id, vec![task(tree_id, "a", None), task(tree_id, "b", Some("a"))]);
            record.title = title.to_owned();
            store.save_timeline_tree(&record).unwrap();
        }
        store.save_timeline_annotation(&annotation(&conv_a, "note-a1-task", "tree-a1", Some("a"))).unwrap();
        store.save_timeline_annotation(&annotation(&conv_a, "note-a1-tree", "tree-a1", None)).unwrap();
        store.save_timeline_annotation(&annotation(&conv_a, "note-a2-task", "tree-a2", Some("a"))).unwrap();
        store.save_timeline_annotation(&annotation(&conv_b, "note-b-task", "tree-b", Some("a"))).unwrap();
        store.set_active_timeline_tree(&conv_a, Some("tree-a1")).unwrap();

        // 会话 A 删除会话 B 的树：事务内归属校验失败，B 的树/任务/讨论完整。
        let error = store.delete_timeline_tree(&conv_a, "tree-b").unwrap_err();
        assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
        assert_eq!(store.list_timeline_trees(&conv_b).unwrap().len(), 1);
        assert_eq!(store.list_timeline_trees(&conv_b).unwrap()[0].tasks.len(), 2);
        assert_eq!(store.list_timeline_annotations(&conv_b).unwrap().len(), 1);
        assert!(store.delete_timeline_tree(&conv_a, "tree-missing").is_err());

        // 删除树 A1：只清理 A1 的树/任务讨论；B 与同会话 A2 的任务 id 相同的讨论保留。
        store.delete_timeline_tree(&conv_a, "tree-a1").unwrap();
        let a_ids: Vec<String> =
            store.list_timeline_trees(&conv_a).unwrap().into_iter().map(|t| t.id).collect();
        assert_eq!(a_ids, vec!["tree-a2".to_owned()]);
        let a_notes = store.list_timeline_annotations(&conv_a).unwrap();
        assert_eq!(a_notes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["note-a2-task"]);
        assert!(store.get_timeline_annotation("note-a1-task").is_err());
        assert!(store.get_timeline_annotation("note-a1-tree").is_err());
        assert_eq!(store.active_timeline_tree_id(&conv_a).unwrap().as_deref(), Some("tree-a2"));
        assert_eq!(store.list_timeline_annotations(&conv_b).unwrap().len(), 1);
        assert_eq!(store.list_timeline_trees(&conv_b).unwrap()[0].tasks.len(), 2);
    }

    #[test]
    fn prune_reports_removes_expired_and_over_limit_oldest() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv = store.new_conversation(None, "裁剪会话", Default::default()).unwrap().id;
        let now = 100 * 24 * 60 * 60 * 1000i64;
        let day = 24 * 60 * 60 * 1000i64;
        for (id, end_ms) in
            [("r-old", now - 8 * day), ("r-mid", now - 1_000), ("r-new1", now - 500), ("r-new2", now)]
        {
            store.insert_timeline_report(&report(&conv, id, end_ms)).unwrap();
        }
        assert_eq!(store.prune_timeline_reports(&conv, now).unwrap(), 1);
        let ids: Vec<String> =
            store.list_timeline_reports(&conv).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["r-mid", "r-new1", "r-new2"]);
        // 参数化上限：仅保留最新 2 条（按 end_ms/created_at/id 升序删最旧）。
        assert_eq!(
            store.prune_timeline_reports_with(&conv, now, TIMELINE_REPORT_RETENTION_MS, 2).unwrap(),
            1
        );
        let ids: Vec<String> =
            store.list_timeline_reports(&conv).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["r-new1", "r-new2"]);
        // 自定义保留时长：1 天前以前全部清理。
        store.insert_timeline_report(&report(&conv, "r-two-days", now - 2 * day)).unwrap();
        assert_eq!(store.prune_timeline_reports_with(&conv, now, day, 100).unwrap(), 1);
        // 上限为 0 时清空该会话报告。
        assert_eq!(
            store.prune_timeline_reports_with(&conv, now, TIMELINE_REPORT_RETENTION_MS, 0).unwrap(),
            2
        );
        assert!(store.list_timeline_reports(&conv).unwrap().is_empty());
        assert_eq!(TIMELINE_REPORT_RETENTION_MS, 7 * 24 * 60 * 60 * 1000);
        assert_eq!(MAX_TIMELINE_REPORTS, 50_400);
    }
}
