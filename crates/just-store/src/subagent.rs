//! 子代理持久化：`subagents` 表（schema v8）的读取、创建、更新与删除。

use just_contracts::{ServiceError, ServiceResult, Timestamp};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::store::{db_error, SqliteStore};

/// 一行子代理元数据；来源子会话仍保存在 `conversations`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentRecord {
    /// 子代理对应的会话 id（`conversations.id`，在本表为主键）。
    pub conversation_id: String,
    /// 所属树根主会话 id。
    pub root_conversation_id: String,
    /// 直接父会话 id（可能是主会话或另一个子代理会话）。
    pub parent_conversation_id: String,
    /// 同父下唯一名称。
    pub name: String,
    /// 创建时的描述（也作为子会话标题）。
    pub description: String,
    /// 嵌套深度；根主会话为 0，直接子代理为 1。
    pub depth: u32,
    /// 代理类型，默认 `subagent`。
    pub agent_type: String,
    /// 创建时间（UTC 毫秒）。
    pub created_at: Timestamp,
    /// 最近更新时间（UTC 毫秒）。
    pub updated_at: Timestamp,
    /// 最近一回合是否成功完成；`None` 表示尚未运行或失败/取消。
    pub last_turn_completed: Option<bool>,
    /// 最近一回合结束时间（UTC 毫秒）。
    pub last_turn_ended_at: Option<Timestamp>,
}

const SUBAGENT_COLUMNS: &str = "conversation_id, root_conversation_id, parent_conversation_id, name, description, depth, agent_type, created_at, updated_at, last_turn_completed, last_turn_ended_at";

fn subagent_from_row(row: &Row<'_>) -> rusqlite::Result<SubagentRecord> {
    let last_turn_completed: Option<i64> = row.get(9)?;
    Ok(SubagentRecord {
        conversation_id: row.get(0)?,
        root_conversation_id: row.get(1)?,
        parent_conversation_id: row.get(2)?,
        name: row.get(3)?,
        description: row.get(4)?,
        depth: u32::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
        agent_type: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        last_turn_completed: last_turn_completed.map(|value| value != 0),
        last_turn_ended_at: row.get(10)?,
    })
}

fn validate_subagent(record: &SubagentRecord) -> ServiceResult<()> {
    if record.conversation_id.trim().is_empty() {
        return Err(ServiceError::invalid_input("子代理会话 id 不能为空"));
    }
    if record.parent_conversation_id.trim().is_empty() {
        return Err(ServiceError::invalid_input("子代理父会话 id 不能为空"));
    }
    if record.root_conversation_id.trim().is_empty() {
        return Err(ServiceError::invalid_input("子代理根会话 id 不能为空"));
    }
    if record.name.trim().is_empty() {
        return Err(ServiceError::invalid_input("子代理名称不能为空"));
    }
    if record.conversation_id == record.parent_conversation_id {
        return Err(ServiceError::invalid_input("子代理不能以自己为父会话"));
    }
    Ok(())
}

fn get_subagent_conn(conn: &Connection, conversation_id: &str) -> ServiceResult<SubagentRecord> {
    conn.query_row(
        &format!("SELECT {SUBAGENT_COLUMNS} FROM subagents WHERE conversation_id = ?1"),
        params![conversation_id],
        subagent_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询子代理", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到子代理 {conversation_id}")))
}

impl SqliteStore {
    /// 创建子代理元数据行；外键要求父子会话均已存在，同父名称唯一。
    pub fn create_subagent(&self, record: &SubagentRecord) -> ServiceResult<SubagentRecord> {
        validate_subagent(record)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existed: Option<String> = tx
                .query_row(
                    "SELECT id FROM conversations WHERE id = ?1",
                    params![record.parent_conversation_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| db_error("查询子代理父会话", e))?;
            if existed.is_none() {
                return Err(ServiceError::not_found(format!(
                    "找不到父会话 {}",
                    record.parent_conversation_id
                )));
            }
            let completed = record.last_turn_completed.map(i64::from);
            tx.execute(
                "INSERT INTO subagents
                    (conversation_id, root_conversation_id, parent_conversation_id, name, description, depth,
                     agent_type, created_at, updated_at, last_turn_completed, last_turn_ended_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    record.conversation_id,
                    record.root_conversation_id,
                    record.parent_conversation_id,
                    record.name,
                    record.description,
                    i64::from(record.depth),
                    record.agent_type,
                    record.created_at,
                    now,
                    completed,
                    record.last_turn_ended_at,
                ],
            )
            .map_err(|e| db_error("创建子代理", e))?;
            let stored = get_subagent_conn(tx, &record.conversation_id)?;
            Ok(stored)
        })
    }

    /// 按子代理会话 id 读取；不存在返回 `NotFound`。
    pub fn get_subagent(&self, conversation_id: &str) -> ServiceResult<SubagentRecord> {
        let conn = self.lock_conn()?;
        get_subagent_conn(&conn, conversation_id)
    }

    /// 列出子代理（按创建时间升序）；可按父会话与/或根会话过滤。
    pub fn list_subagents(
        &self,
        parent_conversation_id: Option<&str>,
        root_conversation_id: Option<&str>,
    ) -> ServiceResult<Vec<SubagentRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {SUBAGENT_COLUMNS} FROM subagents
                 WHERE (?1 IS NULL OR parent_conversation_id = ?1)
                   AND (?2 IS NULL OR root_conversation_id = ?2)
                 ORDER BY created_at ASC, conversation_id ASC"
            ))
            .map_err(|e| db_error("查询子代理列表", e))?;
        let rows = stmt
            .query_map(params![parent_conversation_id, root_conversation_id], subagent_from_row)
            .map_err(|e| db_error("查询子代理列表", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("查询子代理列表", e))?);
        }
        Ok(out)
    }

    /// 列出某树根下的全部子代理（按创建时间升序）。
    pub fn list_subagents_by_root(&self, root_conversation_id: &str) -> ServiceResult<Vec<SubagentRecord>> {
        self.list_subagents(None, Some(root_conversation_id))
    }

    /// 列出某父会话的直接子代理（按创建时间升序）。
    pub fn list_subagents_by_parent(
        &self,
        parent_conversation_id: &str,
    ) -> ServiceResult<Vec<SubagentRecord>> {
        self.list_subagents(Some(parent_conversation_id), None)
    }

    /// 更新可变元数据（名称、描述、最近回合完成标记与结束时间）；刷新 `updated_at`。
    pub fn update_subagent(&self, record: &SubagentRecord) -> ServiceResult<SubagentRecord> {
        validate_subagent(record)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_subagent_conn(tx, &record.conversation_id)?;
            let completed = record.last_turn_completed.map(i64::from);
            tx.execute(
                "UPDATE subagents
                 SET name = ?2, description = ?3, agent_type = ?4, updated_at = ?5,
                     last_turn_completed = ?6, last_turn_ended_at = ?7
                 WHERE conversation_id = ?1",
                params![
                    record.conversation_id,
                    record.name,
                    record.description,
                    record.agent_type,
                    now,
                    completed,
                    record.last_turn_ended_at,
                ],
            )
            .map_err(|e| db_error("更新子代理", e))?;
            let mut stored = get_subagent_conn(tx, &record.conversation_id)?;
            stored.created_at = existing.created_at;
            Ok(stored)
        })
    }

    /// 删除子代理元数据行；不存在返回 `NotFound`。
    pub fn delete_subagent(&self, conversation_id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM subagents WHERE conversation_id = ?1", params![conversation_id])
                .map_err(|e| db_error("删除子代理", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到子代理 {conversation_id}")));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SqliteStore;
    use just_contracts::ConversationOrigin;

    fn store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(dir.path().join("subagents.sqlite")).unwrap();
        (dir, store)
    }

    fn create_conversation(store: &SqliteStore, title: &str) -> String {
        store.new_conversation(None, title, ConversationOrigin::Main).unwrap().id
    }

    fn record(conversation_id: &str, root: &str, parent: &str, name: &str, depth: u32) -> SubagentRecord {
        let now = 1_000;
        SubagentRecord {
            conversation_id: conversation_id.to_owned(),
            root_conversation_id: root.to_owned(),
            parent_conversation_id: parent.to_owned(),
            name: name.to_owned(),
            description: format!("{name} 的描述"),
            depth,
            agent_type: "subagent".to_owned(),
            created_at: now,
            updated_at: now,
            last_turn_completed: None,
            last_turn_ended_at: None,
        }
    }

    #[test]
    fn create_get_list_update_delete_subagent() {
        let (_dir, store) = store();
        let root = create_conversation(&store, "根");
        let child = store.new_conversation(None, "子代理", ConversationOrigin::Subagent).unwrap().id;
        let created = store.create_subagent(&record(&child, &root, &root, "explorer", 1)).unwrap();
        assert_eq!(created.name, "explorer");
        assert_eq!(created.depth, 1);
        assert_eq!(store.get_subagent(&child).unwrap(), created);
        assert_eq!(store.list_subagents_by_parent(&root).unwrap().len(), 1);
        assert_eq!(store.list_subagents(Some(&root), Some(&root)).unwrap().len(), 1);
        assert!(store.list_subagents(Some(&root), Some("other-root")).unwrap().is_empty());

        let mut updated = created.clone();
        updated.description = "新描述".to_owned();
        updated.last_turn_completed = Some(true);
        updated.last_turn_ended_at = Some(2_000);
        let stored = store.update_subagent(&updated).unwrap();
        assert_eq!(stored.description, "新描述");
        assert_eq!(stored.last_turn_completed, Some(true));
        assert_eq!(stored.last_turn_ended_at, Some(2_000));
        assert_eq!(stored.created_at, created.created_at);
        assert!(stored.updated_at >= created.updated_at);

        store.delete_subagent(&child).unwrap();
        assert_eq!(store.get_subagent(&child).unwrap_err().code(), "not_found");
        assert_eq!(store.delete_subagent(&child).unwrap_err().code(), "not_found");
    }

    #[test]
    fn same_parent_name_is_unique_and_missing_parent_is_not_found() {
        let (_dir, store) = store();
        let root = create_conversation(&store, "根");
        let a = store.new_conversation(None, "A", ConversationOrigin::Subagent).unwrap().id;
        let b = store.new_conversation(None, "B", ConversationOrigin::Subagent).unwrap().id;
        store.create_subagent(&record(&a, &root, &root, "worker", 1)).unwrap();
        let conflict = store.create_subagent(&record(&b, &root, &root, "worker", 1)).unwrap_err();
        assert_eq!(conflict.code(), "conflict", "{conflict}");

        let orphan = store.new_conversation(None, "C", ConversationOrigin::Subagent).unwrap().id;
        let err = store.create_subagent(&record(&orphan, &root, "missing-parent", "worker", 1)).unwrap_err();
        assert_eq!(err.code(), "not_found", "{err}");
    }

    #[test]
    fn list_main_conversations_excludes_subagent_and_delete_cascades_record() {
        let (_dir, store) = store();
        let root = create_conversation(&store, "根");
        let child = store.new_conversation(None, "子", ConversationOrigin::Subagent).unwrap().id;
        store.create_subagent(&record(&child, &root, &root, "worker", 1)).unwrap();
        let main = store.list_main_conversations(None).unwrap();
        assert_eq!(main.len(), 1);
        assert_eq!(main[0].id, root);
        store.delete_conversation(&child).unwrap();
        assert_eq!(store.get_subagent(&child).unwrap_err().code(), "not_found");
    }
}
