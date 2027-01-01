//! SqliteStore：Just Agent 的唯一持久化入口。
//!
//! - SqliteStore::open(path) 打开 SQLite 文件数据库，启用 WAL、foreign_keys=ON、
//!   busy_timeout=5000ms，并跑版本化 migration（schema_migrations 表记版本）。
//! - 所有写操作都在事务里完成；失败自动回滚。
//! - 时间是 UTC 毫秒；所有时间戳由注入的 Clock 提供（默认 SystemClock）。
//! - 所有 SQL 参数都走绑定变量，不拼接调用方输入。
//! - providers 的 api_key_ref 只存 CredentialRef 的 JSON 信封（环境变量名或
//!   Windows 凭据管理器条目名），从不保存或回显凭据明文。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use just_contracts::{
    normalize_workspace_color, normalize_workspace_icon, AppSetting, Capability, CapabilityKind, Clock,
    ConversationMeta, ConversationOrigin, ConversationStatus, CredentialRef, EffectiveDecision, Group,
    GroupMember, InputModality, ModelSpec, Override, PermissionPreset, PromptMode, PromptPreset, ProviderApi,
    ProviderProfile, Scope, ServiceError, ServiceResult, Task, TaskStatus, ThinkingLevel, Timestamp,
    TurnOutcome, Workspace,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::codec::{
    decode_credential_ref, decode_levels, decode_modalities, encode_credential_ref, encode_levels,
    encode_modalities, enum_from_db, enum_to_db, invalid_data, origin_from_db, origin_to_parts,
    scope_from_db, scope_to_parts, JSON_SCHEMA_VERSION,
};
use crate::migrations::{Migration, MIGRATIONS};
use crate::scope::{
    evaluate_override as evaluate_override_value, resolve_effective as resolve_effective_value,
    validate_scope, OverrideEvaluation, OverrideTargetKind, ScopeOverride,
};

/// 连接上设置的 SQLite busy_timeout（毫秒）。
pub const BUSY_TIMEOUT_MS: u32 = 5_000;
/// 本程序支持的最高 schema migration 版本（即 MIGRATIONS 的最后一项）。
pub const SCHEMA_VERSION: i64 = 10;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 一个已应用的 schema migration 记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaMigration {
    /// migration 版本号（严格递增）。
    pub version: i64,
    /// migration 名称。
    pub name: String,
    /// 应用时间（UTC 毫秒）。
    pub applied_at: Timestamp,
}

/// just-store 的主入口：内部是 Arc<Mutex<Connection>>，可 Clone 并在线程间共享。
#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
    clock: Arc<dyn Clock>,
    path: String,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").field("path", &self.path).finish()
    }
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> Timestamp {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

fn fresh_id(prefix: &str) -> String {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{prefix}-{nanos:x}-{seq:x}")
}

pub(crate) fn db_error(context: &str, error: rusqlite::Error) -> ServiceError {
    if let rusqlite::Error::SqliteFailure(inner, _) = &error {
        let ext = inner.extended_code.get();
        if ext == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
            || ext == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
        {
            return ServiceError::conflict(format!("{context}：唯一约束冲突（{error}）"));
        }
        if ext == rusqlite::ffi::SQLITE_CONSTRAINT_CHECK
            || ext == rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL
            || ext == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY
        {
            return ServiceError::invalid_input(format!("{context}：约束校验失败（{error}）"));
        }
        if matches!(inner.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) {
            return ServiceError::unavailable(format!("{context}：数据库正忙（{error}）"));
        }
    }
    if matches!(error, rusqlite::Error::FromSqlConversionFailure(..)) {
        return ServiceError::invalid_input(format!("{context}：数据库字段值无效（{error}）"));
    }
    ServiceError::internal(format!("{context}：{error}"))
}

pub(crate) fn ensure_non_empty(field: &str, value: &str) -> ServiceResult<()> {
    if value.trim().is_empty() {
        Err(ServiceError::invalid_input(format!("{field} 不能为空")))
    } else {
        Ok(())
    }
}

impl SqliteStore {
    /// 打开（不存在则创建）数据库并运行 migration。默认使用 SystemClock。
    pub fn open(path: impl AsRef<Path>) -> ServiceResult<Self> {
        Self::open_with_clock(path, Arc::new(SystemClock))
    }

    /// 同上，但允许注入 Clock（测试可用固定时钟；生产用 SystemClock）。
    pub fn open_with_clock(path: impl AsRef<Path>, clock: Arc<dyn Clock>) -> ServiceResult<Self> {
        let path = path.as_ref();
        let memory = path.to_string_lossy() == ":memory:";
        if !memory {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        ServiceError::unavailable(format!("无法创建数据库目录 {}：{e}", parent.display()))
                    })?;
                }
            }
        }
        let mut conn = Connection::open(path).map_err(|e| {
            ServiceError::unavailable(format!("无法打开 SQLite 数据库 {}：{e}", path.display()))
        })?;

        let journal: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|e| db_error("启用 WAL", e))?;
        if !memory && !journal.eq_ignore_ascii_case("wal") {
            return Err(ServiceError::unavailable(format!("SQLite 未能启用 WAL 模式：{journal}")));
        }
        conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(|e| db_error("启用 foreign_keys", e))?;
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .map_err(|e| db_error("读取 foreign_keys", e))?;
        if fk != 1 {
            return Err(ServiceError::internal("SQLite foreign_keys 没有成功开启"));
        }
        conn.busy_timeout(Duration::from_millis(u64::from(BUSY_TIMEOUT_MS)))
            .map_err(|e| db_error("设置 busy_timeout", e))?;
        conn.execute_batch("PRAGMA synchronous = NORMAL;").map_err(|e| db_error("设置 synchronous", e))?;
        run_migrations(&mut conn, clock.as_ref())?;

        let store = Self { conn: Arc::new(Mutex::new(conn)), clock, path: path.display().to_string() };
        store.recover_interrupted_runs()?;
        Ok(store)
    }

    /// 当前数据库文件路径（调试用）。
    pub fn path(&self) -> &str {
        &self.path
    }

    /// 当前 schema 版本（schema_migrations 的 MAX(version)；空库为 0）。
    pub fn schema_version(&self) -> ServiceResult<i64> {
        let conn = self.lock_conn()?;
        conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", [], |row| row.get(0))
            .map_err(|e| db_error("读取 schema 版本", e))
    }

    /// 已应用的 migration 列表（按 version 升序）。
    pub fn list_schema_migrations(&self) -> ServiceResult<Vec<SchemaMigration>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT version, name, applied_at FROM schema_migrations ORDER BY version")
            .map_err(|e| db_error("查询 schema_migrations", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SchemaMigration { version: row.get(0)?, name: row.get(1)?, applied_at: row.get(2)? })
            })
            .map_err(|e| db_error("查询 schema_migrations", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("查询 schema_migrations", e))?);
        }
        Ok(out)
    }

    pub(crate) fn lock_conn(&self) -> ServiceResult<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| ServiceError::internal("SQLite 连接锁已中毒"))
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now_ms()
    }

    /// 所有写操作的统一事务包装：closure 返回 Err 时 tx 被 drop，自动回滚。
    pub(crate) fn with_tx<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> ServiceResult<T>,
    ) -> ServiceResult<T> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(|e| db_error("开启事务", e))?;
        let value = f(&tx)?;
        tx.commit().map_err(|e| db_error("提交事务", e))?;
        Ok(value)
    }
}

fn run_migrations(conn: &mut Connection, clock: &dyn Clock) -> ServiceResult<()> {
    {
        let tx = conn.transaction().map_err(|e| db_error("开启 schema_migrations 事务", e))?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                applied_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| db_error("创建 schema_migrations", e))?;
        tx.commit().map_err(|e| db_error("提交 schema_migrations", e))?;
    }
    let current: i64 = conn
        .query_row("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", [], |row| row.get(0))
        .map_err(|e| db_error("读取 schema 版本", e))?;
    if current > SCHEMA_VERSION {
        return Err(ServiceError::unavailable(format!(
            "数据库 schema 版本 {current} 高于本程序支持的 {SCHEMA_VERSION}"
        )));
    }
    for migration in MIGRATIONS {
        if migration.version <= current {
            continue;
        }
        if migration.foreign_keys_off {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")
                .map_err(|e| db_error("临时关闭 foreign_keys", e))?;
        }
        let result = apply_one_migration(conn, migration, clock);
        if migration.foreign_keys_off {
            conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(|e| db_error("恢复 foreign_keys", e))?;
        }
        result?;
        if migration.foreign_keys_off {
            let violations: i64 = conn
                .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get(0))
                .map_err(|e| db_error("检查 migration 后的外键", e))?;
            if violations > 0 {
                return Err(ServiceError::internal(format!(
                    "migration {} 后存在 {violations} 条外键违规",
                    migration.version
                )));
            }
        }
    }
    Ok(())
}

fn apply_one_migration(conn: &mut Connection, migration: &Migration, clock: &dyn Clock) -> ServiceResult<()> {
    let tx = conn.transaction().map_err(|e| db_error("开启 migration 事务", e))?;
    if let Some(apply) = migration.apply {
        apply(&tx).map_err(|e| db_error("执行 migration", e))?;
    } else {
        tx.execute_batch(migration.sql).map_err(|e| db_error("执行 migration", e))?;
    }
    tx.execute(
        "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
        params![migration.version, migration.name, clock.now_ms()],
    )
    .map_err(|e| db_error("记录 schema_migrations", e))?;
    tx.commit().map_err(|e| db_error("提交 migration", e))?;
    Ok(())
}
// ---------------------------------------------------------------------------
// 行映射与通用查询辅助
// ---------------------------------------------------------------------------

const WORKSPACE_COLUMNS: &str = "id, path, display_name, trusted, pinned, last_opened_at, color, icon";

fn workspace_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: row.get(0)?,
        path: row.get(1)?,
        display_name: row.get(2)?,
        trusted: row.get(3)?,
        pinned: row.get(4)?,
        last_opened_at: row.get(5)?,
        color: row.get(6)?,
        icon: row.get(7)?,
    })
}

fn get_workspace_conn(conn: &Connection, id: &str) -> ServiceResult<Workspace> {
    conn.query_row(
        &format!("SELECT {WORKSPACE_COLUMNS} FROM workspaces WHERE id = ?1"),
        params![id],
        workspace_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询工作区", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到工作区 {id}")))
}

/// 规范化比较用的路径键：去掉末尾分隔符、统一分隔符；Windows 文件路径大小写不敏感。
fn path_compare_key(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    let replaced = trimmed.replace('\\', "/");
    if cfg!(windows) {
        replaced.to_ascii_lowercase()
    } else {
        replaced
    }
}

fn ensure_path_not_taken(conn: &Connection, path: &str, except_id: Option<&str>) -> ServiceResult<()> {
    let key = path_compare_key(path);
    let mut stmt = conn
        .prepare("SELECT id, path, display_name FROM workspaces")
        .map_err(|e| db_error("查询工作区路径", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(|e| db_error("查询工作区路径", e))?;
    for row in rows {
        let (id, existing_path, name) = row.map_err(|e| db_error("查询工作区路径", e))?;
        if except_id.is_some_and(|except| except == id) {
            continue;
        }
        if path_compare_key(&existing_path) == key {
            return Err(ServiceError::conflict(format!("已有工作区「{name}」使用该目录（{id}）：{path}")));
        }
    }
    Ok(())
}

pub(crate) fn ensure_workspace_exists(conn: &Connection, id: &str) -> ServiceResult<()> {
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM workspaces WHERE id = ?1", params![id], |row| row.get(0))
        .optional()
        .map_err(|e| db_error("查询工作区", e))?;
    exists.map(|_| ()).ok_or_else(|| ServiceError::not_found(format!("找不到工作区 {id}")))
}

fn list_workspaces_conn(conn: &Connection) -> ServiceResult<Vec<Workspace>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {WORKSPACE_COLUMNS}
                 FROM workspaces
                 ORDER BY pinned DESC, (last_opened_at IS NULL) ASC, last_opened_at DESC,
                          display_name COLLATE NOCASE ASC, id ASC"
        ))
        .map_err(|e| db_error("查询工作区列表", e))?;
    let rows = stmt.query_map([], workspace_from_row).map_err(|e| db_error("查询工作区列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询工作区列表", e))?);
    }
    Ok(out)
}

impl SqliteStore {
    /// 新建一个工作区（生成 id；pinned=false，last_opened_at=None）。
    ///
    /// path 唯一：同路径重复创建返回 ServiceError::Conflict。
    pub fn create_workspace(
        &self,
        path: &str,
        display_name: &str,
        trusted: bool,
    ) -> ServiceResult<Workspace> {
        ensure_non_empty("工作区路径", path)?;
        ensure_non_empty("工作区显示名", display_name)?;
        let workspace = Workspace {
            id: fresh_id("ws"),
            path: path.to_owned(),
            display_name: display_name.to_owned(),
            trusted,
            pinned: false,
            last_opened_at: None,
            color: None,
            icon: None,
        };
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at, color, icon)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    workspace.id,
                    workspace.path,
                    workspace.display_name,
                    workspace.trusted,
                    workspace.pinned,
                    workspace.last_opened_at,
                    workspace.color,
                    workspace.icon
                ],
            )
            .map_err(|e| db_error("创建工作区", e))?;
            Ok(workspace.clone())
        })
    }

    /// 按 id 取工作区；不存在返回 ServiceError::NotFound。
    pub fn get_workspace(&self, id: &str) -> ServiceResult<Workspace> {
        let conn = self.lock_conn()?;
        get_workspace_conn(&conn, id)
    }

    /// 列表：pinned 优先，其次 last_opened_at 新的在前（NULL 最后），再 display_name。
    pub fn list_workspaces(&self) -> ServiceResult<Vec<Workspace>> {
        let conn = self.lock_conn()?;
        list_workspaces_conn(&conn)
    }

    /// 全量更新工作区字段（id 必须已存在，否则 NotFound）。
    ///
    /// `color` / `icon` 会先经 [normalize_workspace_color] / [normalize_workspace_icon] 校验并规范化；
    /// 非法值返回 `InvalidInput`，且不修改任何行。路径与其他工作区重复返回 `Conflict`。
    pub fn update_workspace(&self, workspace: &Workspace) -> ServiceResult<Workspace> {
        ensure_non_empty("工作区 id", &workspace.id)?;
        ensure_non_empty("工作区路径", &workspace.path)?;
        ensure_non_empty("工作区显示名", &workspace.display_name)?;
        let color = match workspace.color.as_deref() {
            Some(raw) => Some(normalize_workspace_color(raw)?),
            None => None,
        };
        let icon = normalize_workspace_icon(workspace.icon.as_deref())?;
        let normalized = Workspace {
            id: workspace.id.clone(),
            path: workspace.path.clone(),
            display_name: workspace.display_name.clone(),
            trusted: workspace.trusted,
            pinned: workspace.pinned,
            last_opened_at: workspace.last_opened_at,
            color,
            icon,
        };
        self.with_tx(|tx| {
            ensure_workspace_exists(tx, &normalized.id)?;
            ensure_path_not_taken(tx, &normalized.path, Some(&normalized.id))?;
            let changed = tx
                .execute(
                    "UPDATE workspaces
                     SET path = ?2, display_name = ?3, trusted = ?4, pinned = ?5, last_opened_at = ?6,
                         color = ?7, icon = ?8
                     WHERE id = ?1",
                    params![
                        normalized.id,
                        normalized.path,
                        normalized.display_name,
                        normalized.trusted,
                        normalized.pinned,
                        normalized.last_opened_at,
                        normalized.color,
                        normalized.icon
                    ],
                )
                .map_err(|e| db_error("更新工作区", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {}", normalized.id)));
            }
            Ok(normalized.clone())
        })
    }

    /// 删除工作区；其对话、工作区组、工作区 scope override 等随外键级联清理。
    pub fn delete_workspace(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM workspaces WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除工作区", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            Ok(())
        })
    }

    /// 记录打开：last_opened_at = 当前时钟毫秒。
    pub fn touch_workspace(&self, id: &str) -> ServiceResult<Workspace> {
        let now = self.now();
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET last_opened_at = ?2 WHERE id = ?1", params![id, now])
                .map_err(|e| db_error("更新工作区最近打开时间", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 设置置顶标志。
    pub fn set_workspace_pinned(&self, id: &str, pinned: bool) -> ServiceResult<Workspace> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET pinned = ?2 WHERE id = ?1", params![id, pinned])
                .map_err(|e| db_error("设置工作区置顶", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 设置信任标志。
    pub fn set_workspace_trusted(&self, id: &str, trusted: bool) -> ServiceResult<Workspace> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET trusted = ?2 WHERE id = ?1", params![id, trusted])
                .map_err(|e| db_error("设置工作区信任", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 设置工作区颜色。`None` 清除（恢复默认外观）；`Some` 必须是 `#RRGGBB` 并规范化为大写。
    pub fn set_workspace_color(&self, id: &str, color: Option<&str>) -> ServiceResult<Workspace> {
        let normalized = match color {
            Some(raw) => Some(normalize_workspace_color(raw)?),
            None => None,
        };
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET color = ?2 WHERE id = ?1", params![id, normalized])
                .map_err(|e| db_error("设置工作区颜色", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 设置工作区图标（Lucide 小写 kebab 名称，≤64）。`None` / 空串清除为未设置。
    pub fn set_workspace_icon(&self, id: &str, icon: Option<&str>) -> ServiceResult<Workspace> {
        let normalized = normalize_workspace_icon(icon)?;
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET icon = ?2 WHERE id = ?1", params![id, normalized])
                .map_err(|e| db_error("设置工作区图标", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 重置工作区外观（颜色与图标都清为未设置）；其它字段不变。
    pub fn reset_workspace_appearance(&self, id: &str) -> ServiceResult<Workspace> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("UPDATE workspaces SET color = NULL, icon = NULL WHERE id = ?1", params![id])
                .map_err(|e| db_error("重置工作区外观", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 更新工作区注册目录（项目目录）。只改 `workspaces.path`：
    /// 该工作区的 conversations、tasks、flow_maps、settings/defaults 全部保留（按 workspace id 关联）。
    /// 路径重复时返回 `Conflict`（包含已有工作区名与 id）。磁盘校验/绝对化由服务层完成。
    pub fn set_workspace_directory(&self, id: &str, path: &str) -> ServiceResult<Workspace> {
        ensure_non_empty("工作区路径", path)?;
        self.with_tx(|tx| {
            ensure_workspace_exists(tx, id)?;
            ensure_path_not_taken(tx, path, Some(id))?;
            let changed = tx
                .execute("UPDATE workspaces SET path = ?2 WHERE id = ?1", params![id, path])
                .map_err(|e| db_error("更新工作区目录", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到工作区 {id}")));
            }
            get_workspace_conn(tx, id)
        })
    }

    /// 删除工作区注册的同义方法：**只删除 Just Agent 的 DB 注册**（及其级联 DB 行），
    /// 绝不删除、移动或修改磁盘上的项目目录/文件，也不包含任何递归删盘逻辑。
    pub fn delete_workspace_registration(&self, id: &str) -> ServiceResult<()> {
        self.delete_workspace(id)
    }
}

// ---------------------------------------------------------------------------
// 提示词预设
// ---------------------------------------------------------------------------

const PROMPT_PRESET_COLUMNS: &str = "id, name, description, text, mode, is_builtin, created_at, updated_at";

fn prompt_preset_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptPreset> {
    let mode: String = row.get(4)?;
    Ok(PromptPreset {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        text: row.get(3)?,
        mode: enum_from_db(&mode, "prompt_presets.mode")?,
        is_builtin: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn get_prompt_preset_conn(conn: &Connection, id: &str) -> ServiceResult<PromptPreset> {
    conn.query_row(
        &format!("SELECT {PROMPT_PRESET_COLUMNS} FROM prompt_presets WHERE id = ?1"),
        params![id],
        prompt_preset_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询提示词预设", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到提示词预设 {id}")))
}

fn list_prompt_presets_conn(conn: &Connection) -> ServiceResult<Vec<PromptPreset>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name, description, text, mode, is_builtin, created_at, updated_at
             FROM prompt_presets ORDER BY is_builtin DESC, name COLLATE NOCASE ASC, id ASC",
        )
        .map_err(|e| db_error("查询提示词预设", e))?;
    let rows = stmt.query_map([], prompt_preset_from_row).map_err(|e| db_error("查询提示词预设", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询提示词预设", e))?);
    }
    Ok(out)
}

impl SqliteStore {
    /// 新建自定义提示词预设（is_builtin=false；id 生成）。name 唯一。
    pub fn create_prompt_preset(
        &self,
        name: &str,
        description: &str,
        text: &str,
        mode: PromptMode,
    ) -> ServiceResult<PromptPreset> {
        ensure_non_empty("提示词预设名称", name)?;
        let now = self.now();
        let preset = PromptPreset {
            id: fresh_id("preset"),
            name: name.to_owned(),
            description: description.to_owned(),
            text: text.to_owned(),
            mode,
            is_builtin: false,
            created_at: now,
            updated_at: now,
        };
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO prompt_presets
                    (id, name, description, text, mode, is_builtin, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    preset.id,
                    preset.name,
                    preset.description,
                    preset.text,
                    enum_to_db(&preset.mode, "prompt_presets.mode")?,
                    preset.is_builtin,
                    preset.created_at,
                    preset.updated_at
                ],
            )
            .map_err(|e| db_error("创建提示词预设", e))?;
            Ok(preset.clone())
        })
    }

    /// 按 id 取提示词预设；不存在 NotFound。
    pub fn get_prompt_preset(&self, id: &str) -> ServiceResult<PromptPreset> {
        let conn = self.lock_conn()?;
        get_prompt_preset_conn(&conn, id)
    }

    /// 列出全部提示词预设（内置在前，按 name 不区分大小写）。
    pub fn list_prompt_presets(&self) -> ServiceResult<Vec<PromptPreset>> {
        let conn = self.lock_conn()?;
        list_prompt_presets_conn(&conn)
    }

    /// 更新自定义预设（name/description/text/mode）；内置预设不可修改。
    pub fn update_prompt_preset(&self, preset: &PromptPreset) -> ServiceResult<PromptPreset> {
        ensure_non_empty("提示词预设 id", &preset.id)?;
        ensure_non_empty("提示词预设名称", &preset.name)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_prompt_preset_conn(tx, &preset.id)?;
            if existing.is_builtin || preset.is_builtin {
                return Err(ServiceError::permission_denied("内置提示词预设不可修改"));
            }
            let mut updated = preset.clone();
            updated.is_builtin = false;
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            tx.execute(
                "UPDATE prompt_presets SET name = ?2, description = ?3, text = ?4, mode = ?5, updated_at = ?6
                 WHERE id = ?1",
                params![
                    updated.id,
                    updated.name,
                    updated.description,
                    updated.text,
                    enum_to_db(&updated.mode, "prompt_presets.mode")?,
                    updated.updated_at
                ],
            )
            .map_err(|e| db_error("更新提示词预设", e))?;
            Ok(updated)
        })
    }

    /// 删除自定义提示词预设并清掉对话里的悬空引用；内置预设不可删除。
    pub fn delete_prompt_preset(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let existing = get_prompt_preset_conn(tx, id)?;
            if existing.is_builtin {
                return Err(ServiceError::permission_denied("内置提示词预设不可删除"));
            }
            tx.execute(
                "UPDATE conversations SET prompt_preset_id = NULL WHERE prompt_preset_id = ?1",
                params![id],
            )
            .map_err(|e| db_error("清理提示词预设引用", e))?;
            let changed = tx
                .execute("DELETE FROM prompt_presets WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除提示词预设", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到提示词预设 {id}")));
            }
            Ok(())
        })
    }
}
// ---------------------------------------------------------------------------
// Provider 与 Model
// ---------------------------------------------------------------------------

const PROVIDER_COLUMNS: &str =
    "id, name, base_url, api, api_key_ref, default_model, enabled, created_at, updated_at";

fn provider_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProviderProfile> {
    let api: String = row.get(3)?;
    let api_key_ref: Option<String> = row.get(4)?;
    let api_key_ref = match api_key_ref {
        Some(raw) => Some(decode_credential_ref(&raw)?),
        None => None,
    };
    Ok(ProviderProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        base_url: row.get(2)?,
        api: enum_from_db(&api, "providers.api")?,
        api_key_ref,
        default_model: row.get(5)?,
        enabled: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn get_provider_conn(conn: &Connection, id: &str) -> ServiceResult<ProviderProfile> {
    conn.query_row(
        &format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE id = ?1"),
        params![id],
        provider_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询提供商", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到提供商 {id}")))
}

fn list_providers_conn(conn: &Connection) -> ServiceResult<Vec<ProviderProfile>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {PROVIDER_COLUMNS} FROM providers ORDER BY name COLLATE NOCASE ASC, id ASC"
        ))
        .map_err(|e| db_error("查询提供商列表", e))?;
    let rows = stmt.query_map([], provider_from_row).map_err(|e| db_error("查询提供商列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询提供商列表", e))?);
    }
    Ok(out)
}

const MODEL_COLUMNS: &str =
    "id, provider_id, name, model_id, context_window, max_output_tokens, input, reasoning_levels, enabled, created_at, updated_at";

fn model_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelSpec> {
    let input_raw: String = row.get(6)?;
    let levels_raw: String = row.get(7)?;
    Ok(ModelSpec {
        id: row.get(0)?,
        provider_id: row.get(1)?,
        name: row.get(2)?,
        model_id: row.get(3)?,
        context_window: row.get(4)?,
        max_output_tokens: row.get(5)?,
        input: decode_modalities(&input_raw)?,
        reasoning_levels: decode_levels(&levels_raw)?,
        enabled: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn get_model_conn(conn: &Connection, id: &str) -> ServiceResult<ModelSpec> {
    conn.query_row(&format!("SELECT {MODEL_COLUMNS} FROM models WHERE id = ?1"), params![id], model_from_row)
        .optional()
        .map_err(|e| db_error("查询模型", e))?
        .ok_or_else(|| ServiceError::not_found(format!("找不到模型 {id}")))
}

fn list_models_conn(conn: &Connection) -> ServiceResult<Vec<ModelSpec>> {
    let mut stmt = conn
        .prepare(&format!("SELECT {MODEL_COLUMNS} FROM models ORDER BY name COLLATE NOCASE ASC, id ASC"))
        .map_err(|e| db_error("查询模型列表", e))?;
    let rows = stmt.query_map([], model_from_row).map_err(|e| db_error("查询模型列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询模型列表", e))?);
    }
    Ok(out)
}

fn list_models_by_provider_conn(conn: &Connection, provider_id: &str) -> ServiceResult<Vec<ModelSpec>> {
    // 按存在性列表：provider 不存在是 NotFound；存在但没有模型才是空 Vec。
    get_provider_conn(conn, provider_id)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {MODEL_COLUMNS} FROM models WHERE provider_id = ?1
                 ORDER BY name COLLATE NOCASE ASC, id ASC"
        ))
        .map_err(|e| db_error("查询提供商模型", e))?;
    let rows =
        stmt.query_map(params![provider_id], model_from_row).map_err(|e| db_error("查询提供商模型", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询提供商模型", e))?);
    }
    Ok(out)
}

fn ensure_model_belongs_to_provider(
    conn: &Connection,
    model_id: &str,
    provider_id: &str,
) -> ServiceResult<()> {
    let model = get_model_conn(conn, model_id)?;
    if model.provider_id != provider_id {
        return Err(ServiceError::invalid_input(format!("模型 {model_id} 不属于提供商 {provider_id}")));
    }
    Ok(())
}

impl SqliteStore {
    /// 新建提供商（id 生成；name 唯一）。api_key_ref 只存 CredentialRef 引用。
    ///
    /// 新提供商还没有任何模型，因此 default_model 参数当前只接受 None；
    /// 传 Some(..) 返回清晰 InvalidInput。创建模型后请用 set_provider_default_model 设置。
    #[allow(clippy::too_many_arguments)]
    pub fn create_provider(
        &self,
        name: &str,
        base_url: &str,
        api: ProviderApi,
        api_key_ref: Option<CredentialRef>,
        default_model: Option<&str>,
        enabled: bool,
    ) -> ServiceResult<ProviderProfile> {
        ensure_non_empty("提供商名称", name)?;
        ensure_non_empty("提供商 base_url", base_url)?;
        if default_model.is_some() {
            return Err(ServiceError::invalid_input(
                "新建提供商时不能指定 default_model；请先创建提供商和模型，再用 set_provider_default_model 设置",
            ));
        }
        let now = self.now();
        let id = fresh_id("provider");
        let api_key_json = match &api_key_ref {
            Some(reference) => Some(encode_credential_ref(reference)?),
            None => None,
        };
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO providers
                    (id, name, base_url, api, api_key_ref, default_model, enabled, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id,
                    name,
                    base_url,
                    enum_to_db(&api, "providers.api")?,
                    api_key_json,
                    default_model,
                    enabled,
                    now,
                    now
                ],
            )
            .map_err(|e| db_error("创建提供商", e))?;
            Ok(ProviderProfile {
                id: id.clone(),
                name: name.to_owned(),
                base_url: base_url.to_owned(),
                api,
                api_key_ref,
                default_model: default_model.map(str::to_owned),
                enabled,
                created_at: now,
                updated_at: now,
            })
        })
    }

    /// 按 id 取提供商；不存在 NotFound。
    pub fn get_provider(&self, id: &str) -> ServiceResult<ProviderProfile> {
        let conn = self.lock_conn()?;
        get_provider_conn(&conn, id)
    }

    /// 全部提供商，按 name 不区分大小写升序。
    pub fn list_providers(&self) -> ServiceResult<Vec<ProviderProfile>> {
        let conn = self.lock_conn()?;
        list_providers_conn(&conn)
    }

    /// 全量更新提供商（created_at 保留原值，updated_at 刷新）。
    pub fn update_provider(&self, provider: &ProviderProfile) -> ServiceResult<ProviderProfile> {
        ensure_non_empty("提供商 id", &provider.id)?;
        ensure_non_empty("提供商名称", &provider.name)?;
        ensure_non_empty("提供商 base_url", &provider.base_url)?;
        let now = self.now();
        let api_key_json = match &provider.api_key_ref {
            Some(reference) => Some(encode_credential_ref(reference)?),
            None => None,
        };
        self.with_tx(|tx| {
            let existing = get_provider_conn(tx, &provider.id)?;
            if let Some(model) = &provider.default_model {
                ensure_model_belongs_to_provider(tx, model, &provider.id)?;
            }
            let mut updated = provider.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            tx.execute(
                "UPDATE providers
                 SET name = ?2, base_url = ?3, api = ?4, api_key_ref = ?5, default_model = ?6,
                     enabled = ?7, updated_at = ?8
                 WHERE id = ?1",
                params![
                    updated.id,
                    updated.name,
                    updated.base_url,
                    enum_to_db(&updated.api, "providers.api")?,
                    api_key_json,
                    updated.default_model,
                    updated.enabled,
                    updated.updated_at
                ],
            )
            .map_err(|e| db_error("更新提供商", e))?;
            Ok(updated)
        })
    }

    /// 设置 provider 的默认模型；None 表示清除。模型必须属于该 provider。
    pub fn set_provider_default_model(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> ServiceResult<ProviderProfile> {
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_provider_conn(tx, provider_id)?;
            if let Some(model) = model_id {
                ensure_model_belongs_to_provider(tx, model, provider_id)?;
            }
            tx.execute(
                "UPDATE providers SET default_model = ?2, updated_at = ?3 WHERE id = ?1",
                params![provider_id, model_id, now],
            )
            .map_err(|e| db_error("设置默认模型", e))?;
            let mut updated = existing;
            updated.default_model = model_id.map(str::to_owned);
            updated.updated_at = now;
            Ok(updated)
        })
    }

    /// 删除提供商（级联删其模型，并清理 conversation.model_ref 的悬空引用）。
    pub fn delete_provider(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            tx.execute(
                "UPDATE conversations SET model_ref = NULL
                 WHERE model_ref IN (SELECT id FROM models WHERE provider_id = ?1)",
                params![id],
            )
            .map_err(|e| db_error("清理提供商的模型引用", e))?;
            let changed = tx
                .execute("DELETE FROM providers WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除提供商", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到提供商 {id}")));
            }
            Ok(())
        })
    }

    /// 新建模型（id 生成；同 provider 下 name 唯一）。context_window/max_output_tokens 必须 > 0。
    #[allow(clippy::too_many_arguments)]
    pub fn create_model(
        &self,
        provider_id: &str,
        name: &str,
        model_id: &str,
        context_window: u32,
        max_output_tokens: u32,
        input: &[InputModality],
        reasoning_levels: &[ThinkingLevel],
        enabled: bool,
    ) -> ServiceResult<ModelSpec> {
        ensure_non_empty("模型名称", name)?;
        ensure_non_empty("上游 model_id", model_id)?;
        if context_window == 0 {
            return Err(ServiceError::invalid_input("context_window 必须大于 0"));
        }
        if max_output_tokens == 0 {
            return Err(ServiceError::invalid_input("max_output_tokens 必须大于 0"));
        }
        let now = self.now();
        let id = fresh_id("model");
        let input_json = encode_modalities(input)?;
        let levels_json = encode_levels(reasoning_levels)?;
        self.with_tx(|tx| {
            let exists: Option<i64> = tx
                .query_row("SELECT 1 FROM providers WHERE id = ?1", params![provider_id], |row| row.get(0))
                .optional()
                .map_err(|e| db_error("查询提供商", e))?;
            if exists.is_none() {
                return Err(ServiceError::not_found(format!("找不到提供商 {provider_id}")));
            }
            tx.execute(
                "INSERT INTO models
                    (id, provider_id, name, model_id, context_window, max_output_tokens,
                     input, reasoning_levels, enabled, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    provider_id,
                    name,
                    model_id,
                    context_window,
                    max_output_tokens,
                    input_json,
                    levels_json,
                    enabled,
                    now,
                    now
                ],
            )
            .map_err(|e| db_error("创建模型", e))?;
            Ok(ModelSpec {
                id: id.clone(),
                provider_id: provider_id.to_owned(),
                name: name.to_owned(),
                model_id: model_id.to_owned(),
                context_window,
                max_output_tokens,
                input: input.to_vec(),
                reasoning_levels: reasoning_levels.to_vec(),
                enabled,
                created_at: now,
                updated_at: now,
            })
        })
    }

    /// 按 id 取模型；不存在 NotFound。
    pub fn get_model(&self, id: &str) -> ServiceResult<ModelSpec> {
        let conn = self.lock_conn()?;
        get_model_conn(&conn, id)
    }

    /// 全部模型。
    pub fn list_models(&self) -> ServiceResult<Vec<ModelSpec>> {
        let conn = self.lock_conn()?;
        list_models_conn(&conn)
    }

    /// 某提供商下的模型列表。
    pub fn list_models_by_provider(&self, provider_id: &str) -> ServiceResult<Vec<ModelSpec>> {
        let conn = self.lock_conn()?;
        list_models_by_provider_conn(&conn, provider_id)
    }

    /// 全量更新模型（created_at 保留原值，updated_at 刷新）。
    pub fn update_model(&self, model: &ModelSpec) -> ServiceResult<ModelSpec> {
        ensure_non_empty("模型 id", &model.id)?;
        ensure_non_empty("模型名称", &model.name)?;
        ensure_non_empty("上游 model_id", &model.model_id)?;
        if model.context_window == 0 {
            return Err(ServiceError::invalid_input("context_window 必须大于 0"));
        }
        if model.max_output_tokens == 0 {
            return Err(ServiceError::invalid_input("max_output_tokens 必须大于 0"));
        }
        let now = self.now();
        let input_json = encode_modalities(&model.input)?;
        let levels_json = encode_levels(&model.reasoning_levels)?;
        self.with_tx(|tx| {
            let existing = get_model_conn(tx, &model.id)?;
            let provider: Option<i64> = tx
                .query_row("SELECT 1 FROM providers WHERE id = ?1", params![model.provider_id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|e| db_error("查询提供商", e))?;
            if provider.is_none() {
                return Err(ServiceError::not_found(format!("找不到提供商 {}", model.provider_id)));
            }
            if existing.provider_id != model.provider_id {
                // 模型换 provider 时，旧 provider 的 default_model 不能继续指向它；
                // 同一事务清理，随后 update_provider 不会失败也不会悬空。
                tx.execute(
                    "UPDATE providers SET default_model = NULL WHERE id = ?1 AND default_model = ?2",
                    params![existing.provider_id, model.id],
                )
                .map_err(|e| db_error("清理旧提供商默认模型", e))?;
            }
            let mut updated = model.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            tx.execute(
                "UPDATE models
                 SET provider_id = ?2, name = ?3, model_id = ?4, context_window = ?5,
                     max_output_tokens = ?6, input = ?7, reasoning_levels = ?8, enabled = ?9,
                     updated_at = ?10
                 WHERE id = ?1",
                params![
                    updated.id,
                    updated.provider_id,
                    updated.name,
                    updated.model_id,
                    updated.context_window,
                    updated.max_output_tokens,
                    input_json,
                    levels_json,
                    updated.enabled,
                    updated.updated_at
                ],
            )
            .map_err(|e| db_error("更新模型", e))?;
            Ok(updated)
        })
    }

    /// 删除模型，并清掉 provider.default_model / conversation.model_ref 的引用。
    pub fn delete_model(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            tx.execute("UPDATE providers SET default_model = NULL WHERE default_model = ?1", params![id])
                .map_err(|e| db_error("清理默认模型引用", e))?;
            tx.execute("UPDATE conversations SET model_ref = NULL WHERE model_ref = ?1", params![id])
                .map_err(|e| db_error("清理对话模型引用", e))?;
            let changed = tx
                .execute("DELETE FROM models WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除模型", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到模型 {id}")));
            }
            Ok(())
        })
    }
}
// ---------------------------------------------------------------------------
// Capability、Group 与组成员
// ---------------------------------------------------------------------------

const CAPABILITY_COLUMNS: &str = "id, kind, name, description, source_path, version, created_at, updated_at";

fn capability_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Capability> {
    let kind: String = row.get(1)?;
    Ok(Capability {
        id: row.get(0)?,
        kind: enum_from_db(&kind, "capabilities.kind")?,
        name: row.get(2)?,
        description: row.get(3)?,
        source_path: row.get(4)?,
        version: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn get_capability_conn(conn: &Connection, id: &str) -> ServiceResult<Capability> {
    conn.query_row(
        &format!("SELECT {CAPABILITY_COLUMNS} FROM capabilities WHERE id = ?1"),
        params![id],
        capability_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询 capability", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到 capability {id}")))
}

fn list_capabilities_conn(conn: &Connection) -> ServiceResult<Vec<Capability>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, kind, name, description, source_path, version, created_at, updated_at
             FROM capabilities ORDER BY kind ASC, name COLLATE NOCASE ASC, id ASC",
        )
        .map_err(|e| db_error("查询 capability 列表", e))?;
    let rows = stmt.query_map([], capability_from_row).map_err(|e| db_error("查询 capability 列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询 capability 列表", e))?);
    }
    Ok(out)
}

const GROUP_COLUMNS: &str = "id, name, description, scope_kind, workspace_id, created_at, updated_at";

fn group_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Group> {
    let scope_kind: String = row.get(3)?;
    let workspace_id: Option<String> = row.get(4)?;
    Ok(Group {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        scope: scope_from_db(&scope_kind, workspace_id)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn get_group_conn(conn: &Connection, id: &str) -> ServiceResult<Group> {
    conn.query_row(&format!("SELECT {GROUP_COLUMNS} FROM groups WHERE id = ?1"), params![id], group_from_row)
        .optional()
        .map_err(|e| db_error("查询组", e))?
        .ok_or_else(|| ServiceError::not_found(format!("找不到组 {id}")))
}

fn list_groups_conn(conn: &Connection) -> ServiceResult<Vec<Group>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name, description, scope_kind, workspace_id, created_at, updated_at
             FROM groups ORDER BY scope_kind ASC, COALESCE(workspace_id, '') ASC, name COLLATE NOCASE ASC, id ASC",
        )
        .map_err(|e| db_error("查询组列表", e))?;
    let rows = stmt.query_map([], group_from_row).map_err(|e| db_error("查询组列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询组列表", e))?);
    }
    Ok(out)
}

fn list_group_members_conn(conn: &Connection, group_id: &str) -> ServiceResult<Vec<GroupMember>> {
    get_group_conn(conn, group_id)?;
    let mut stmt = conn
        .prepare("SELECT group_id, capability_id FROM group_members WHERE group_id = ?1 ORDER BY capability_id ASC")
        .map_err(|e| db_error("查询组成员", e))?;
    let rows = stmt
        .query_map(params![group_id], |row| {
            Ok(GroupMember { group_id: row.get(0)?, capability_id: row.get(1)? })
        })
        .map_err(|e| db_error("查询组成员", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询组成员", e))?);
    }
    Ok(out)
}

fn list_all_group_members_conn(conn: &Connection) -> ServiceResult<Vec<GroupMember>> {
    let mut stmt = conn
        .prepare("SELECT group_id, capability_id FROM group_members ORDER BY group_id ASC, capability_id ASC")
        .map_err(|e| db_error("查询全部组成员", e))?;
    let rows = stmt
        .query_map([], |row| Ok(GroupMember { group_id: row.get(0)?, capability_id: row.get(1)? }))
        .map_err(|e| db_error("查询全部组成员", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询全部组成员", e))?);
    }
    Ok(out)
}

impl SqliteStore {
    /// 新建 capability（id 生成；同 kind 下 name 唯一）。
    pub fn create_capability(
        &self,
        kind: CapabilityKind,
        name: &str,
        description: &str,
        source_path: &str,
        version: Option<&str>,
    ) -> ServiceResult<Capability> {
        ensure_non_empty("capability 名称", name)?;
        let now = self.now();
        let cap = Capability {
            id: fresh_id("cap"),
            kind,
            name: name.to_owned(),
            description: description.to_owned(),
            source_path: source_path.to_owned(),
            version: version.map(str::to_owned),
            created_at: now,
            updated_at: now,
        };
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO capabilities
                    (id, kind, name, description, source_path, version, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    cap.id,
                    enum_to_db(&cap.kind, "capabilities.kind")?,
                    cap.name,
                    cap.description,
                    cap.source_path,
                    cap.version,
                    cap.created_at,
                    cap.updated_at
                ],
            )
            .map_err(|e| db_error("创建 capability", e))?;
            Ok(cap.clone())
        })
    }

    /// 按 id 取 capability；不存在 NotFound。
    pub fn get_capability(&self, id: &str) -> ServiceResult<Capability> {
        let conn = self.lock_conn()?;
        get_capability_conn(&conn, id)
    }

    /// 全部 capability。
    pub fn list_capabilities(&self) -> ServiceResult<Vec<Capability>> {
        let conn = self.lock_conn()?;
        list_capabilities_conn(&conn)
    }

    /// 某 kind 的 capability。
    pub fn list_capabilities_by_kind(&self, kind: CapabilityKind) -> ServiceResult<Vec<Capability>> {
        let all = self.list_capabilities()?;
        Ok(all.into_iter().filter(|c| c.kind == kind).collect())
    }

    /// 全量更新 capability（created_at 保留原值，updated_at 刷新）。
    pub fn update_capability(&self, capability: &Capability) -> ServiceResult<Capability> {
        ensure_non_empty("capability id", &capability.id)?;
        ensure_non_empty("capability 名称", &capability.name)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_capability_conn(tx, &capability.id)?;
            let mut updated = capability.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            tx.execute(
                "UPDATE capabilities
                 SET kind = ?2, name = ?3, description = ?4, source_path = ?5, version = ?6, updated_at = ?7
                 WHERE id = ?1",
                params![
                    updated.id,
                    enum_to_db(&updated.kind, "capabilities.kind")?,
                    updated.name,
                    updated.description,
                    updated.source_path,
                    updated.version,
                    updated.updated_at
                ],
            )
            .map_err(|e| db_error("更新 capability", e))?;
            Ok(updated)
        })
    }

    /// 删除 capability：组员由外键级联删；它的 scope override 在本事务里清掉。
    pub fn delete_capability(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            tx.execute(
                "DELETE FROM scope_overrides WHERE target_kind = 'capability' AND target_id = ?1",
                params![id],
            )
            .map_err(|e| db_error("清理 capability 覆盖", e))?;
            tx.execute("DELETE FROM mcp_tool_overrides WHERE capability_id = ?1", params![id])
                .map_err(|e| db_error("清理工具权限覆盖", e))?;
            let changed = tx
                .execute("DELETE FROM capabilities WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除 capability", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到 capability {id}")));
            }
            Ok(())
        })
    }

    /// 以原 id 重新插入一条 capability（用于删除技能后的撤销还原）。
    ///
    /// 保留原 created_at/updated_at；id 或 (kind, name) 冲突返回 Conflict。
    pub fn restore_capability(&self, capability: &Capability) -> ServiceResult<Capability> {
        ensure_non_empty("capability id", &capability.id)?;
        ensure_non_empty("capability 名称", &capability.name)?;
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO capabilities
                    (id, kind, name, description, source_path, version, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    capability.id,
                    enum_to_db(&capability.kind, "capabilities.kind")?,
                    capability.name,
                    capability.description,
                    capability.source_path,
                    capability.version,
                    capability.created_at,
                    capability.updated_at
                ],
            )
            .map_err(|e| db_error("还原 capability", e))?;
            Ok(capability.clone())
        })
    }

    /// 新建组（id 生成；同 scope 下 name 唯一，COLLATE NOCASE）。
    pub fn create_group(&self, name: &str, description: &str, scope: Scope) -> ServiceResult<Group> {
        ensure_non_empty("组名", name)?;
        validate_scope(&scope)?;
        let now = self.now();
        let (scope_kind, workspace_id) = scope_to_parts(&scope)?;
        let group = Group {
            id: fresh_id("group"),
            name: name.to_owned(),
            description: description.to_owned(),
            scope,
            created_at: now,
            updated_at: now,
        };
        self.with_tx(|tx| {
            if let Some(ws) = &workspace_id {
                ensure_workspace_exists(tx, ws)?;
            }
            tx.execute(
                "INSERT INTO groups (id, name, description, scope_kind, workspace_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    group.id,
                    group.name,
                    group.description,
                    scope_kind,
                    workspace_id,
                    group.created_at,
                    group.updated_at
                ],
            )
            .map_err(|e| db_error("创建组", e))?;
            Ok(group.clone())
        })
    }

    /// 按 id 取组；不存在 NotFound。
    pub fn get_group(&self, id: &str) -> ServiceResult<Group> {
        let conn = self.lock_conn()?;
        get_group_conn(&conn, id)
    }

    /// 全部组。
    pub fn list_groups(&self) -> ServiceResult<Vec<Group>> {
        let conn = self.lock_conn()?;
        list_groups_conn(&conn)
    }

    /// 某 scope 的组。Workspace(id) 不存在返回 NotFound；存在但无组返回空 Vec。
    pub fn list_groups_for_scope(&self, scope: &Scope) -> ServiceResult<Vec<Group>> {
        validate_scope(scope)?;
        let conn = self.lock_conn()?;
        if let Scope::Workspace(ws) = scope {
            ensure_workspace_exists(&conn, ws)?;
        }
        let all = list_groups_conn(&conn)?;
        Ok(all.into_iter().filter(|g| &g.scope == scope).collect())
    }

    /// 全量更新组（created_at 保留原值，updated_at 刷新）。
    ///
    /// 若 scope 变化，同一事务里清掉该组全部 group-target scope override（旧 scope 的
    /// 启用状态不迁移、不复活）。调用方需在新 scope 重新 set_group_enabled 才启用。
    pub fn update_group(&self, group: &Group) -> ServiceResult<Group> {
        ensure_non_empty("组 id", &group.id)?;
        ensure_non_empty("组名", &group.name)?;
        validate_scope(&group.scope)?;
        let (scope_kind, workspace_id) = scope_to_parts(&group.scope)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_group_conn(tx, &group.id)?;
            if let Some(ws) = &workspace_id {
                ensure_workspace_exists(tx, ws)?;
            }
            let mut updated = group.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            let scope_changed = existing.scope != updated.scope;
            tx.execute(
                "UPDATE groups SET name = ?2, description = ?3, scope_kind = ?4, workspace_id = ?5, updated_at = ?6
                 WHERE id = ?1",
                params![updated.id, updated.name, updated.description, scope_kind, workspace_id, updated.updated_at],
            )
            .map_err(|e| db_error("更新组", e))?;
            if scope_changed {
                tx.execute(
                    "DELETE FROM scope_overrides WHERE target_kind = 'group' AND target_id = ?1",
                    params![updated.id],
                )
                .map_err(|e| db_error("清理组的旧 scope override", e))?;
            }
            Ok(updated)
        })
    }

    /// 删除组：成员外键级联删；该组的 group scope override 在本事务里清掉。
    pub fn delete_group(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            tx.execute(
                "DELETE FROM scope_overrides WHERE target_kind = 'group' AND target_id = ?1",
                params![id],
            )
            .map_err(|e| db_error("清理组覆盖", e))?;
            let changed = tx
                .execute("DELETE FROM groups WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除组", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到组 {id}")));
            }
            Ok(())
        })
    }

    /// 把 capability 加入组（幂等）。group 或 capability 不存在返回 NotFound。
    pub fn add_group_member(&self, group_id: &str, capability_id: &str) -> ServiceResult<GroupMember> {
        self.with_tx(|tx| {
            get_group_conn(tx, group_id)?;
            get_capability_conn(tx, capability_id)?;
            tx.execute(
                "INSERT OR IGNORE INTO group_members (group_id, capability_id) VALUES (?1, ?2)",
                params![group_id, capability_id],
            )
            .map_err(|e| db_error("添加组成员", e))?;
            Ok(GroupMember { group_id: group_id.to_owned(), capability_id: capability_id.to_owned() })
        })
    }

    /// 从组移除 capability；成员关系不存在返回 NotFound。
    pub fn remove_group_member(&self, group_id: &str, capability_id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute(
                    "DELETE FROM group_members WHERE group_id = ?1 AND capability_id = ?2",
                    params![group_id, capability_id],
                )
                .map_err(|e| db_error("移除组成员", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到组成员 {group_id} -> {capability_id}")));
            }
            Ok(())
        })
    }

    /// 某组的成员（按 capability_id 升序）；组不存在返回 NotFound。
    pub fn list_group_members(&self, group_id: &str) -> ServiceResult<Vec<GroupMember>> {
        let conn = self.lock_conn()?;
        list_group_members_conn(&conn, group_id)
    }

    /// 全部组成员关系（供 resolve_effective 或调试）。
    pub fn list_all_group_members(&self) -> ServiceResult<Vec<GroupMember>> {
        let conn = self.lock_conn()?;
        list_all_group_members_conn(&conn)
    }
}
// ---------------------------------------------------------------------------
// Scope override 与生效判定
// ---------------------------------------------------------------------------

fn scope_override_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScopeOverride> {
    let scope_kind: String = row.get(0)?;
    let workspace_id: Option<String> = row.get(1)?;
    let target_kind: String = row.get(2)?;
    let value: String = row.get(4)?;
    let target_kind = OverrideTargetKind::parse_str(&target_kind)
        .ok_or_else(|| invalid_data(format!("scope_overrides.target_kind 无效：{target_kind:?}")))?;
    Ok(ScopeOverride {
        scope: scope_from_db(&scope_kind, workspace_id)?,
        target_kind,
        target_id: row.get(3)?,
        value: enum_from_db(&value, "scope_overrides.value")?,
        updated_at: row.get(5)?,
    })
}

fn get_scope_override_conn(
    conn: &Connection,
    scope: &Scope,
    target_kind: OverrideTargetKind,
    target_id: &str,
) -> ServiceResult<Option<ScopeOverride>> {
    let (scope_kind, workspace_id) = scope_to_parts(scope)?;
    let workspace_key = workspace_id.unwrap_or_default();
    conn.query_row(
        "SELECT scope_kind, workspace_id, target_kind, target_id, value, updated_at
         FROM scope_overrides
         WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2 AND target_kind = ?3 AND target_id = ?4",
        params![scope_kind, workspace_key, target_kind.as_str(), target_id],
        scope_override_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询 scope override", e))
}

fn list_scope_overrides_conn(conn: &Connection) -> ServiceResult<Vec<ScopeOverride>> {
    let mut stmt = conn
        .prepare(
            "SELECT scope_kind, workspace_id, target_kind, target_id, value, updated_at
             FROM scope_overrides ORDER BY scope_kind ASC, COALESCE(workspace_id, '') ASC, target_kind ASC, target_id ASC",
        )
        .map_err(|e| db_error("查询 scope override 列表", e))?;
    let rows =
        stmt.query_map([], scope_override_from_row).map_err(|e| db_error("查询 scope override 列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询 scope override 列表", e))?);
    }
    Ok(out)
}

impl SqliteStore {
    /// 设置一条 scope override（upsert）：scope + target_kind + target_id 唯一。
    ///
    /// target_kind=Group 时，scope 必须等于该组自身的 scope，否则返回可读的
    /// InvalidInput（防止 Scope 与 id 不符）；capability/group 不存在 NotFound。
    pub fn set_scope_override(
        &self,
        scope: &Scope,
        target_kind: OverrideTargetKind,
        target_id: &str,
        value: Override,
    ) -> ServiceResult<ScopeOverride> {
        validate_scope(scope)?;
        ensure_non_empty("override target_id", target_id)?;
        let (scope_kind, workspace_id) = scope_to_parts(scope)?;
        let workspace_key = workspace_id.clone().unwrap_or_default();
        let value_db = enum_to_db(&value, "scope_overrides.value")?;
        let now = self.now();
        self.with_tx(|tx| {
            if let Some(ws) = &workspace_id {
                ensure_workspace_exists(tx, ws)?;
            }
            match target_kind {
                OverrideTargetKind::Capability => {
                    get_capability_conn(tx, target_id)?;
                }
                OverrideTargetKind::Group => {
                    let group = get_group_conn(tx, target_id)?;
                    if &group.scope != scope {
                        return Err(ServiceError::invalid_input(format!(
                            "组的 scope 与 override 的 scope 不一致：组 {target_id} 属于 {:?}",
                            group.scope
                        )));
                    }
                }
            }
            let existing = get_scope_override_conn(tx, scope, target_kind, target_id)?;
            if existing.is_some() {
                tx.execute(
                    "UPDATE scope_overrides SET value = ?5, updated_at = ?6
                     WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2 AND target_kind = ?3 AND target_id = ?4",
                    params![scope_kind, workspace_key, target_kind.as_str(), target_id, value_db, now],
                )
                .map_err(|e| db_error("更新 scope override", e))?;
            } else {
                tx.execute(
                    "INSERT INTO scope_overrides
                        (scope_kind, workspace_id, target_kind, target_id, value, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![scope_kind, workspace_id, target_kind.as_str(), target_id, value_db, now],
                )
                .map_err(|e| db_error("新增 scope override", e))?;
            }
            Ok(ScopeOverride {
                scope: scope.clone(),
                target_kind,
                target_id: target_id.to_owned(),
                value,
                updated_at: now,
            })
        })
    }

    /// 读一条 scope override（没有返回 None）。
    pub fn get_scope_override(
        &self,
        scope: &Scope,
        target_kind: OverrideTargetKind,
        target_id: &str,
    ) -> ServiceResult<Option<ScopeOverride>> {
        let conn = self.lock_conn()?;
        get_scope_override_conn(&conn, scope, target_kind, target_id)
    }

    /// 全部 scope override。
    pub fn list_scope_overrides(&self) -> ServiceResult<Vec<ScopeOverride>> {
        let conn = self.lock_conn()?;
        list_scope_overrides_conn(&conn)
    }

    /// 清除一条 scope override；不存在返回 NotFound。
    pub fn clear_scope_override(
        &self,
        scope: &Scope,
        target_kind: OverrideTargetKind,
        target_id: &str,
    ) -> ServiceResult<()> {
        validate_scope(scope)?;
        let (scope_kind, workspace_id) = scope_to_parts(scope)?;
        let workspace_key = workspace_id.unwrap_or_default();
        self.with_tx(|tx| {
            let changed = tx
                .execute(
                    "DELETE FROM scope_overrides
                     WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2 AND target_kind = ?3 AND target_id = ?4",
                    params![scope_kind, workspace_key, target_kind.as_str(), target_id],
                )
                .map_err(|e| db_error("清除 scope override", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到 scope override：{target_id}")));
            }
            Ok(())
        })
    }

    /// 设置某 capability 在某个 scope 的直接 override（On/Off/Inherit）。
    pub fn set_capability_override(
        &self,
        scope: &Scope,
        capability_id: &str,
        value: Override,
    ) -> ServiceResult<ScopeOverride> {
        self.set_scope_override(scope, OverrideTargetKind::Capability, capability_id, value)
    }

    /// 设置某个组的启用开关：写入该组自身 scope 下的 group target override。
    pub fn set_group_enabled(&self, group_id: &str, enabled: bool) -> ServiceResult<ScopeOverride> {
        let group = self.get_group(group_id)?;
        self.set_scope_override(
            &group.scope,
            OverrideTargetKind::Group,
            group_id,
            if enabled { Override::On } else { Override::Off },
        )
    }

    /// 数据库支持的 resolve_effective：校验 capability/workspace 存在后调用纯函数。
    pub fn resolve_effective(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<EffectiveDecision> {
        let conn = self.lock_conn()?;
        get_capability_conn(&conn, capability_id)?;
        if let Some(ws) = workspace_id {
            if ws.trim().is_empty() {
                return Err(ServiceError::invalid_input("workspace_id 不能为空"));
            }
            ensure_workspace_exists(&conn, ws)?;
        }
        let groups = list_groups_conn(&conn)?;
        let members = list_all_group_members_conn(&conn)?;
        let overrides = list_scope_overrides_conn(&conn)?;
        Ok(resolve_effective_value(capability_id, workspace_id, &groups, &members, &overrides))
    }

    /// 数据库支持的逐层解释：与 resolve_effective 同一 decision + 各组详情。
    pub fn evaluate_override(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<OverrideEvaluation> {
        let conn = self.lock_conn()?;
        get_capability_conn(&conn, capability_id)?;
        if let Some(ws) = workspace_id {
            if ws.trim().is_empty() {
                return Err(ServiceError::invalid_input("workspace_id 不能为空"));
            }
            ensure_workspace_exists(&conn, ws)?;
        }
        let groups = list_groups_conn(&conn)?;
        let members = list_all_group_members_conn(&conn)?;
        let overrides = list_scope_overrides_conn(&conn)?;
        Ok(evaluate_override_value(capability_id, workspace_id, &groups, &members, &overrides))
    }
}

/// 单个 MCP 工具在某一层的显式权限覆盖记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolOverride {
    /// 覆盖所在层（Global 或 Workspace(id)）。
    pub scope: Scope,
    /// MCP capability id。
    pub capability_id: String,
    /// 工具名（服务器最近一次发现的原始工具名）。
    pub tool_name: String,
    /// true = 显式启用，false = 显式禁用。
    pub enabled: bool,
    /// 更新时间（UTC 毫秒）。
    pub updated_at: i64,
}

fn mcp_tool_override_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, Option<String>, String, String, i64, i64)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
}

impl SqliteStore {
    /// 设置/清除某 MCP 工具在指定层的显式开关：`Some(true/false)` upsert，`None` 清除该层覆盖。
    pub fn set_mcp_tool_override(
        &self,
        scope: &Scope,
        capability_id: &str,
        tool_name: &str,
        enabled: Option<bool>,
    ) -> ServiceResult<()> {
        validate_scope(scope)?;
        ensure_non_empty("工具名", tool_name)?;
        let (scope_kind, workspace_id) = scope_to_parts(scope)?;
        let workspace_key = workspace_id.clone().unwrap_or_default();
        let now = self.now();
        self.with_tx(|tx| {
            if let Some(ws) = &workspace_id {
                ensure_workspace_exists(tx, ws)?;
            }
            get_capability_conn(tx, capability_id)?;
            match enabled {
                None => {
                    tx.execute(
                        "DELETE FROM mcp_tool_overrides
                         WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2
                           AND capability_id = ?3 AND tool_name = ?4",
                        params![scope_kind, workspace_key, capability_id, tool_name],
                    )
                    .map_err(|e| db_error("清除工具权限覆盖", e))?;
                }
                Some(enabled) => {
                    let existing: Option<i64> = tx
                        .query_row(
                            "SELECT enabled FROM mcp_tool_overrides
                             WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2
                               AND capability_id = ?3 AND tool_name = ?4",
                            params![scope_kind, workspace_key, capability_id, tool_name],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|e| db_error("查询工具权限覆盖", e))?;
                    let value = if enabled { 1i64 } else { 0i64 };
                    if existing.is_some() {
                        tx.execute(
                            "UPDATE mcp_tool_overrides SET enabled = ?5, updated_at = ?6
                             WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2
                               AND capability_id = ?3 AND tool_name = ?4",
                            params![scope_kind, workspace_key, capability_id, tool_name, value, now],
                        )
                        .map_err(|e| db_error("更新工具权限覆盖", e))?;
                    } else {
                        tx.execute(
                            "INSERT INTO mcp_tool_overrides
                                (scope_kind, workspace_id, capability_id, tool_name, enabled, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![scope_kind, workspace_id, capability_id, tool_name, value, now],
                        )
                        .map_err(|e| db_error("新增工具权限覆盖", e))?;
                    }
                }
            }
            Ok(())
        })
    }

    /// 读取某 MCP 工具在指定层的显式覆盖（无则 None）。
    pub fn get_mcp_tool_override(
        &self,
        scope: &Scope,
        capability_id: &str,
        tool_name: &str,
    ) -> ServiceResult<Option<bool>> {
        validate_scope(scope)?;
        let (scope_kind, workspace_id) = scope_to_parts(scope)?;
        let workspace_key = workspace_id.unwrap_or_default();
        let conn = self.lock_conn()?;
        let value: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM mcp_tool_overrides
                 WHERE scope_kind = ?1 AND COALESCE(workspace_id, '') = ?2
                   AND capability_id = ?3 AND tool_name = ?4",
                params![scope_kind, workspace_key, capability_id, tool_name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("查询工具权限覆盖", e))?;
        Ok(value.map(|v| v != 0))
    }

    /// 列出某 MCP 工具的全部层覆盖记录（Global 在前，其后按工作区 id 排序）。
    pub fn list_mcp_tool_overrides(&self, capability_id: &str) -> ServiceResult<Vec<McpToolOverride>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT scope_kind, workspace_id, capability_id, tool_name, enabled, updated_at
                 FROM mcp_tool_overrides WHERE capability_id = ?1
                 ORDER BY scope_kind ASC, COALESCE(workspace_id, '') ASC, tool_name ASC",
            )
            .map_err(|e| db_error("查询工具权限覆盖列表", e))?;
        let rows = stmt
            .query_map(params![capability_id], mcp_tool_override_from_row)
            .map_err(|e| db_error("查询工具权限覆盖列表", e))?;
        let mut out = Vec::new();
        for row in rows {
            let (scope_kind, workspace_id, capability_id, tool_name, enabled, updated_at) =
                row.map_err(|e| db_error("读取工具权限覆盖", e))?;
            out.push(McpToolOverride {
                scope: scope_from_db(&scope_kind, workspace_id)
                    .map_err(|e| db_error("解析工具权限作用域", e))?,
                capability_id,
                tool_name,
                enabled: enabled != 0,
                updated_at,
            });
        }
        Ok(out)
    }

    /// 有效工具开关：工作区显式 > 全局显式 > 默认启用。
    pub fn effective_mcp_tool_enabled(
        &self,
        capability_id: &str,
        tool_name: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<bool> {
        let conn = self.lock_conn()?;
        get_capability_conn(&conn, capability_id)?;
        if let Some(ws) = workspace_id {
            if ws.trim().is_empty() {
                return Err(ServiceError::invalid_input("workspace_id 不能为空"));
            }
            ensure_workspace_exists(&conn, ws)?;
            let value: Option<i64> = conn
                .query_row(
                    "SELECT enabled FROM mcp_tool_overrides
                     WHERE scope_kind = 'workspace' AND workspace_id = ?1
                       AND capability_id = ?2 AND tool_name = ?3",
                    params![ws, capability_id, tool_name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| db_error("查询工作区工具权限", e))?;
            if let Some(value) = value {
                return Ok(value != 0);
            }
        }
        let value: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM mcp_tool_overrides
                 WHERE scope_kind = 'global' AND workspace_id IS NULL
                   AND capability_id = ?1 AND tool_name = ?2",
                params![capability_id, tool_name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("查询全局工具权限", e))?;
        Ok(value.map(|v| v != 0).unwrap_or(true))
    }
}
// ---------------------------------------------------------------------------
// Conversation
// ---------------------------------------------------------------------------

const CONVERSATION_COLUMNS: &str = "id, workspace_id, title, session_path, prompt_preset_id, model_ref, thinking, permission, computer_use, origin_kind, origin_conversation_id, origin_after_entry_id, pinned, archived, status, created_at, updated_at, unread, last_turn_outcome";

fn conversation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationMeta> {
    let permission: String = row.get(7)?;
    let origin_kind: String = row.get(9)?;
    let origin_conversation_id: Option<String> = row.get(10)?;
    let origin_after_entry_id: Option<String> = row.get(11)?;
    let status: String = row.get(14)?;
    let last_turn_outcome: Option<String> = row.get(18)?;
    let last_turn_outcome = match last_turn_outcome.as_deref() {
        Some(raw) => Some(enum_from_db::<TurnOutcome>(raw, "conversations.last_turn_outcome")?),
        None => None,
    };
    Ok(ConversationMeta {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        title: row.get(2)?,
        session_path: row.get(3)?,
        prompt_preset_id: row.get(4)?,
        model_ref: row.get(5)?,
        thinking: row.get(6)?,
        permission: enum_from_db(&permission, "conversations.permission")?,
        computer_use: row.get(8)?,
        origin: origin_from_db(&origin_kind, origin_conversation_id, origin_after_entry_id)?,
        pinned: row.get(12)?,
        archived: row.get(13)?,
        status: enum_from_db(&status, "conversations.status")?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        unread: row.get(17)?,
        last_turn_outcome,
    })
}

fn get_conversation_conn(conn: &Connection, id: &str) -> ServiceResult<ConversationMeta> {
    conn.query_row(
        &format!("SELECT {CONVERSATION_COLUMNS} FROM conversations WHERE id = ?1"),
        params![id],
        conversation_from_row,
    )
    .optional()
    .map_err(|e| db_error("查询对话", e))?
    .ok_or_else(|| ServiceError::not_found(format!("找不到对话 {id}")))
}

fn list_conversations_conn(conn: &Connection) -> ServiceResult<Vec<ConversationMeta>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {CONVERSATION_COLUMNS} FROM conversations
             ORDER BY pinned DESC, updated_at DESC, created_at DESC, id ASC"
        ))
        .map_err(|e| db_error("查询对话列表", e))?;
    let rows = stmt.query_map([], conversation_from_row).map_err(|e| db_error("查询对话列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询对话列表", e))?);
    }
    Ok(out)
}

fn validate_conversation_meta(conn: &Connection, meta: &ConversationMeta) -> ServiceResult<()> {
    ensure_non_empty("对话 id", &meta.id)?;
    if let Some(ws) = &meta.workspace_id {
        ensure_workspace_exists(conn, ws)?;
    }
    if let Some(preset) = &meta.prompt_preset_id {
        get_prompt_preset_conn(conn, preset)?;
    }
    if let Some(model_ref) = &meta.model_ref {
        get_model_conn(conn, model_ref)?;
    }
    if let Some(thinking) = &meta.thinking {
        let valid = ThinkingLevel::ALL.iter().any(|level| level.as_str() == thinking);
        if !valid {
            return Err(ServiceError::invalid_input(format!("未知的 thinking 档位：{thinking}")));
        }
    }
    if meta.last_turn_outcome == Some(TurnOutcome::Running) {
        return Err(ServiceError::invalid_input(
            "last_turn_outcome 只持久化终态或等待交互；运行中由 status 表达，不写 Running",
        ));
    }
    if let ConversationOrigin::Side { origin_conversation_id, .. } = &meta.origin {
        if origin_conversation_id == &meta.id {
            return Err(ServiceError::invalid_input("对话 origin 不能指向自己（成环）"));
        }
        // 沿 origin 链检查环（也容忍数据库中已有的非标准链）。
        let mut cursor = Some(origin_conversation_id.clone());
        let mut steps = 0usize;
        let mut direct_origin_is_main = false;
        while let Some(id) = cursor {
            if id == meta.id {
                return Err(ServiceError::invalid_input("对话 origin 不能形成环"));
            }
            let current = get_conversation_conn(conn, &id)?;
            if steps == 0 {
                direct_origin_is_main = matches!(&current.origin, ConversationOrigin::Main);
            }
            match &current.origin {
                ConversationOrigin::Side { origin_conversation_id: next, .. } => {
                    cursor = Some(next.clone());
                }
                _ => break,
            }
            steps += 1;
            if steps > 1000 {
                return Err(ServiceError::invalid_input("对话 origin 链过深或成环"));
            }
        }
        if !direct_origin_is_main {
            return Err(ServiceError::invalid_input(format!(
                "侧边对话只能源自主对话（Main）；{origin_conversation_id} 不是主对话"
            )));
        }
    }
    // 仍有侧边对话以本对话为来源时，本对话必须保持 Main。
    if !matches!(&meta.origin, ConversationOrigin::Main) {
        let has_side_children: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM conversations
                 WHERE origin_kind = 'side' AND origin_conversation_id = ?1 LIMIT 1",
                params![&meta.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("查询侧边对话引用", e))?;
        if has_side_children.is_some() {
            return Err(ServiceError::invalid_input("仍有侧边对话以该对话为来源，origin 必须保持 Main"));
        }
    }
    Ok(())
}

impl SqliteStore {
    /// 持久化一个调用方已构造好的 ConversationMeta（id/时间戳原样保存）。
    pub fn create_conversation(&self, meta: &ConversationMeta) -> ServiceResult<ConversationMeta> {
        let (origin_kind, origin_conv, origin_after) = origin_to_parts(&meta.origin)?;
        self.with_tx(|tx| {
            validate_conversation_meta(tx, meta)?;
            let last_turn_outcome = match &meta.last_turn_outcome {
                Some(outcome) => Some(enum_to_db(outcome, "conversations.last_turn_outcome")?),
                None => None,
            };
            tx.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, session_path, prompt_preset_id, model_ref, thinking, permission,
                     computer_use, origin_kind, origin_conversation_id, origin_after_entry_id, pinned, archived,
                     status, created_at, updated_at, unread, last_turn_outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    meta.id,
                    meta.workspace_id,
                    meta.title,
                    meta.session_path,
                    meta.prompt_preset_id,
                    meta.model_ref,
                    meta.thinking,
                    enum_to_db(&meta.permission, "conversations.permission")?,
                    meta.computer_use,
                    origin_kind,
                    origin_conv,
                    origin_after,
                    meta.pinned,
                    meta.archived,
                    enum_to_db(&meta.status, "conversations.status")?,
                    meta.created_at,
                    meta.updated_at,
                    meta.unread,
                    last_turn_outcome
                ],
            )
            .map_err(|e| db_error("创建对话", e))?;
            Ok(meta.clone())
        })
    }

    /// 便捷新建对话：生成 id、时间 now、安全默认（FullAccess、computer_use=false、Idle）。
    pub fn new_conversation(
        &self,
        workspace_id: Option<&str>,
        title: &str,
        origin: ConversationOrigin,
    ) -> ServiceResult<ConversationMeta> {
        let now = self.now();
        let meta = ConversationMeta {
            id: fresh_id("conv"),
            workspace_id: workspace_id.map(str::to_owned),
            title: title.to_owned(),
            session_path: None,
            prompt_preset_id: None,
            model_ref: None,
            thinking: None,
            permission: PermissionPreset::FullAccess,
            computer_use: false,
            origin,
            pinned: false,
            archived: false,
            status: ConversationStatus::Idle,
            created_at: now,
            updated_at: now,
            unread: false,
            last_turn_outcome: None,
        };
        self.create_conversation(&meta)
    }

    /// 按 id 取对话；不存在 NotFound。
    pub fn get_conversation(&self, id: &str) -> ServiceResult<ConversationMeta> {
        let conn = self.lock_conn()?;
        get_conversation_conn(&conn, id)
    }

    /// 全部对话：pinned 优先，然后 updated_at 新的在前。
    pub fn list_conversations(&self) -> ServiceResult<Vec<ConversationMeta>> {
        let conn = self.lock_conn()?;
        list_conversations_conn(&conn)
    }

    /// 某工作区的对话（同 list 的排序）。workspace 不存在返回 NotFound；无对话返回空 Vec。
    pub fn list_conversations_for_workspace(
        &self,
        workspace_id: &str,
    ) -> ServiceResult<Vec<ConversationMeta>> {
        let conn = self.lock_conn()?;
        validate_scope(&Scope::Workspace(workspace_id.to_owned()))?;
        ensure_workspace_exists(&conn, workspace_id)?;
        let all = list_conversations_conn(&conn)?;
        Ok(all.into_iter().filter(|c| c.workspace_id.as_deref() == Some(workspace_id)).collect())
    }

    /// 主对话列表（origin_kind=main，不含 side/subagent）；可按 workspace 过滤。
    ///
    /// Some(workspace_id) 不存在返回 NotFound；存在的 workspace 没有主对话返回空 Vec。
    pub fn list_main_conversations(
        &self,
        workspace_id: Option<&str>,
    ) -> ServiceResult<Vec<ConversationMeta>> {
        let conn = self.lock_conn()?;
        if let Some(ws) = workspace_id {
            validate_scope(&Scope::Workspace(ws.to_owned()))?;
            ensure_workspace_exists(&conn, ws)?;
        }
        let all = list_conversations_conn(&conn)?;
        Ok(all
            .into_iter()
            .filter(|c| matches!(c.origin, ConversationOrigin::Main))
            .filter(|c| match workspace_id {
                Some(ws) => c.workspace_id.as_deref() == Some(ws),
                None => true,
            })
            .collect())
    }

    /// 全量更新对话（created_at 保留原值，updated_at 刷新为现在）。
    pub fn update_conversation(&self, meta: &ConversationMeta) -> ServiceResult<ConversationMeta> {
        let (origin_kind, origin_conv, origin_after) = origin_to_parts(&meta.origin)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_conversation_conn(tx, &meta.id)?;
            validate_conversation_meta(tx, meta)?;
            let mut updated = meta.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            let last_turn_outcome = match &updated.last_turn_outcome {
                Some(outcome) => Some(enum_to_db(outcome, "conversations.last_turn_outcome")?),
                None => None,
            };
            tx.execute(
                "UPDATE conversations
                 SET workspace_id = ?2, title = ?3, session_path = ?4, prompt_preset_id = ?5,
                     model_ref = ?6, thinking = ?7, permission = ?8, computer_use = ?9,
                     origin_kind = ?10, origin_conversation_id = ?11, origin_after_entry_id = ?12,
                     pinned = ?13, archived = ?14, status = ?15, updated_at = ?16, unread = ?17,
                     last_turn_outcome = ?18
                 WHERE id = ?1",
                params![
                    updated.id,
                    updated.workspace_id,
                    updated.title,
                    updated.session_path,
                    updated.prompt_preset_id,
                    updated.model_ref,
                    updated.thinking,
                    enum_to_db(&updated.permission, "conversations.permission")?,
                    updated.computer_use,
                    origin_kind,
                    origin_conv,
                    origin_after,
                    updated.pinned,
                    updated.archived,
                    enum_to_db(&updated.status, "conversations.status")?,
                    updated.updated_at,
                    updated.unread,
                    last_turn_outcome
                ],
            )
            .map_err(|e| db_error("更新对话", e))?;
            Ok(updated)
        })
    }

    /// 删除对话（任务、侧边对话经外键级联清理）。
    pub fn delete_conversation(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM conversations WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除对话", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到对话 {id}")));
            }
            Ok(())
        })
    }

    /// 改标题并刷新 updated_at。
    pub fn set_conversation_title(&self, id: &str, title: &str) -> ServiceResult<ConversationMeta> {
        self.patch_conversation(id, |m| m.title = title.to_owned())
    }

    /// 改置顶并刷新 updated_at。
    pub fn set_conversation_pinned(&self, id: &str, pinned: bool) -> ServiceResult<ConversationMeta> {
        self.patch_conversation(id, |m| m.pinned = pinned)
    }

    /// 改归档并刷新 updated_at。
    pub fn set_conversation_archived(&self, id: &str, archived: bool) -> ServiceResult<ConversationMeta> {
        self.patch_conversation(id, |m| m.archived = archived)
    }

    /// 改状态并刷新 updated_at。
    pub fn set_conversation_status(
        &self,
        id: &str,
        status: ConversationStatus,
    ) -> ServiceResult<ConversationMeta> {
        self.patch_conversation(id, |m| m.status = status)
    }

    /// 设置已读/未读（只改 unread 与 updated_at）。
    pub fn set_conversation_unread(&self, id: &str, unread: bool) -> ServiceResult<ConversationMeta> {
        self.patch_conversation(id, |m| m.unread = unread)
    }

    /// 持久化“最后一回合结果”（Completed/Failed/Interrupted/Aborted/WaitingForInteraction，
    /// 或 None 表示从未运行）。`Some(Running)` 被拒绝（运行中由 status 表达）。
    pub fn set_conversation_last_turn_outcome(
        &self,
        id: &str,
        outcome: Option<TurnOutcome>,
    ) -> ServiceResult<ConversationMeta> {
        if outcome == Some(TurnOutcome::Running) {
            return Err(ServiceError::invalid_input(
                "last_turn_outcome 不持久化 Running；运行中保留上一次终态或 None",
            ));
        }
        self.patch_conversation(id, |m| m.last_turn_outcome = outcome)
    }

    /// 把会话移动到另一个工作区（目标工作区必须存在，否则 NotFound）。
    ///
    /// 只改 `workspace_id`（与 updated_at）：
    /// - 消息历史（session.state）、任务、侧边对话关系（origin_conversation_id 按对话 id 引用）、
    ///   置顶/归档/未读/最后一回合结果与其它元数据全部保留；
    /// - 工作流地图（flow_maps）按 workspace_id 保存，本方法不删除、不迁移任何图；
    ///   地图中对对话的引用按对话 id 解析，仍然有效；
    /// - 侧边对话是独立会话行，不随主对话迁走（其 origin 引用保持有效）；
    /// - 源工作区允许因此变空。
    pub fn move_conversation_to_workspace(
        &self,
        id: &str,
        target_workspace_id: &str,
    ) -> ServiceResult<ConversationMeta> {
        ensure_non_empty("目标工作区 id", target_workspace_id)?;
        let now = self.now();
        self.with_tx(|tx| {
            ensure_workspace_exists(tx, target_workspace_id)?;
            let existing = get_conversation_conn(tx, id)?;
            let changed = tx
                .execute(
                    "UPDATE conversations SET workspace_id = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, target_workspace_id, now],
                )
                .map_err(|e| db_error("移动会话到工作区", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到对话 {id}")));
            }
            let mut moved = existing;
            moved.workspace_id = Some(target_workspace_id.to_owned());
            moved.updated_at = now;
            Ok(moved)
        })
    }

    fn patch_conversation(
        &self,
        id: &str,
        patch: impl FnOnce(&mut ConversationMeta),
    ) -> ServiceResult<ConversationMeta> {
        self.with_tx(|tx| {
            let mut meta = get_conversation_conn(tx, id)?;
            patch(&mut meta);
            let now = self.now();
            meta.updated_at = now;
            let (origin_kind, origin_conv, origin_after) = origin_to_parts(&meta.origin)?;
            let last_turn_outcome = match &meta.last_turn_outcome {
                Some(outcome) => Some(enum_to_db(outcome, "conversations.last_turn_outcome")?),
                None => None,
            };
            tx.execute(
                "UPDATE conversations SET title = ?2, pinned = ?3, archived = ?4, status = ?5,
                 updated_at = ?6, unread = ?7, last_turn_outcome = ?8 WHERE id = ?1",
                params![
                    meta.id,
                    meta.title,
                    meta.pinned,
                    meta.archived,
                    enum_to_db(&meta.status, "conversations.status")?,
                    meta.updated_at,
                    meta.unread,
                    last_turn_outcome
                ],
            )
            .map_err(|e| db_error("更新对话", e))?;
            let _ = (origin_kind, origin_conv, origin_after);
            Ok(meta)
        })
    }
}
// ---------------------------------------------------------------------------
// Task
// ---------------------------------------------------------------------------

const TASK_COLUMNS: &str =
    "id, conversation_id, parent_id, title, status, done, total, note, details, created_at, updated_at";

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let status: String = row.get(4)?;
    Ok(Task {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        parent_id: row.get(2)?,
        title: row.get(3)?,
        status: enum_from_db(&status, "tasks.status")?,
        done: usize::try_from(row.get::<_, i64>(5)?).map_err(|_| invalid_data("tasks.done 不能为负"))?,
        total: usize::try_from(row.get::<_, i64>(6)?).map_err(|_| invalid_data("tasks.total 不能为负"))?,
        note: row.get(7)?,
        details: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn get_task_conn(conn: &Connection, id: &str) -> ServiceResult<Task> {
    conn.query_row(&format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"), params![id], task_from_row)
        .optional()
        .map_err(|e| db_error("查询任务", e))?
        .ok_or_else(|| ServiceError::not_found(format!("找不到任务 {id}")))
}

fn list_tasks_conn(conn: &Connection, conversation_id: &str) -> ServiceResult<Vec<Task>> {
    // 按存在性列表：conversation 不存在是 NotFound；存在但没任务才是空 Vec。
    get_conversation_conn(conn, conversation_id)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE conversation_id = ?1 ORDER BY created_at ASC, id ASC"
        ))
        .map_err(|e| db_error("查询任务列表", e))?;
    let rows =
        stmt.query_map(params![conversation_id], task_from_row).map_err(|e| db_error("查询任务列表", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询任务列表", e))?);
    }
    Ok(out)
}

fn list_all_tasks_conn(conn: &Connection) -> ServiceResult<Vec<Task>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks ORDER BY conversation_id ASC, created_at ASC, id ASC"
        ))
        .map_err(|e| db_error("查询全部任务", e))?;
    let rows = stmt.query_map([], task_from_row).map_err(|e| db_error("查询全部任务", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| db_error("查询全部任务", e))?);
    }
    Ok(out)
}

fn validate_task_counts(status: TaskStatus, done: usize, total: usize) -> ServiceResult<()> {
    if done > total {
        return Err(ServiceError::invalid_input(format!("任务 done={done} 不能大于 total={total}")));
    }
    if status == TaskStatus::Done && done != total {
        return Err(ServiceError::invalid_input("TaskStatus::Done 要求 done == total"));
    }
    Ok(())
}

fn validate_task_parent(
    conn: &Connection,
    task_id: &str,
    conversation_id: &str,
    parent_id: Option<&str>,
) -> ServiceResult<()> {
    let Some(mut cursor) = parent_id.map(str::to_owned) else { return Ok(()) };
    let mut depth = 0usize;
    loop {
        if cursor == task_id {
            return Err(ServiceError::invalid_input("任务父子关系不能成环"));
        }
        let parent = get_task_conn(conn, &cursor)?;
        if parent.conversation_id != conversation_id {
            return Err(ServiceError::invalid_input("父任务必须属于同一对话"));
        }
        match parent.parent_id {
            Some(next) => {
                cursor = next;
                depth += 1;
                if depth > 10_000 {
                    return Err(ServiceError::invalid_input("任务父子关系过深或成环"));
                }
            }
            None => return Ok(()),
        }
    }
}

impl SqliteStore {
    /// 新建任务（id 生成；时间 now）。校验 done<=total、Done 时 done==total、父子不跨对话不成环。
    #[allow(clippy::too_many_arguments)]
    pub fn create_task(
        &self,
        conversation_id: &str,
        parent_id: Option<&str>,
        title: &str,
        status: TaskStatus,
        done: usize,
        total: usize,
        note: &str,
        details: &str,
    ) -> ServiceResult<Task> {
        ensure_non_empty("任务标题", title)?;
        validate_task_counts(status, done, total)?;
        let now = self.now();
        let id = fresh_id("task");
        self.with_tx(|tx| {
            get_conversation_conn(tx, conversation_id)?;
            validate_task_parent(tx, &id, conversation_id, parent_id)?;
            tx.execute(
                "INSERT INTO tasks
                    (id, conversation_id, parent_id, title, status, done, total, note, details, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    conversation_id,
                    parent_id,
                    title,
                    enum_to_db(&status, "tasks.status")?,
                    done as i64,
                    total as i64,
                    note,
                    details,
                    now,
                    now
                ],
            )
            .map_err(|e| db_error("创建任务", e))?;
            Ok(Task {
                id: id.clone(),
                conversation_id: conversation_id.to_owned(),
                parent_id: parent_id.map(str::to_owned),
                title: title.to_owned(),
                status,
                done,
                total,
                note: note.to_owned(),
                details: details.to_owned(),
                created_at: now,
                updated_at: now,
            })
        })
    }

    /// 按 id 取任务；不存在 NotFound。
    pub fn get_task(&self, id: &str) -> ServiceResult<Task> {
        let conn = self.lock_conn()?;
        get_task_conn(&conn, id)
    }

    /// 某对话的任务（按 created_at 升序）。
    pub fn list_tasks(&self, conversation_id: &str) -> ServiceResult<Vec<Task>> {
        let conn = self.lock_conn()?;
        list_tasks_conn(&conn, conversation_id)
    }

    /// 全部任务。
    pub fn list_all_tasks(&self) -> ServiceResult<Vec<Task>> {
        let conn = self.lock_conn()?;
        list_all_tasks_conn(&conn)
    }

    /// 全量更新任务（created_at 保留原值，updated_at 刷新），并重新做环/计数校验。
    ///
    /// 有父任务、有子任务或新指定父任务时不允许跨 conversation 移动（InvalidInput），
    /// 保证任务树永远只在同一对话内；没有任何父子关联的孤立任务可迁移到别的对话。
    pub fn update_task(&self, task: &Task) -> ServiceResult<Task> {
        ensure_non_empty("任务 id", &task.id)?;
        ensure_non_empty("任务标题", &task.title)?;
        validate_task_counts(task.status, task.done, task.total)?;
        let now = self.now();
        self.with_tx(|tx| {
            let existing = get_task_conn(tx, &task.id)?;
            if existing.conversation_id != task.conversation_id {
                let has_children: Option<i64> = tx
                    .query_row("SELECT 1 FROM tasks WHERE parent_id = ?1 LIMIT 1", params![task.id], |row| {
                        row.get(0)
                    })
                    .optional()
                    .map_err(|e| db_error("查询任务子节点", e))?;
                if existing.parent_id.is_some() || task.parent_id.is_some() || has_children.is_some() {
                    return Err(ServiceError::invalid_input(
                        "任务存在父/子关联时不能跨对话移动；请先解除关联或迁移整棵子树",
                    ));
                }
            }
            get_conversation_conn(tx, &task.conversation_id)?;
            validate_task_parent(tx, &task.id, &task.conversation_id, task.parent_id.as_deref())?;
            let mut updated = task.clone();
            updated.created_at = existing.created_at;
            updated.updated_at = now;
            tx.execute(
                "UPDATE tasks
                 SET conversation_id = ?2, parent_id = ?3, title = ?4, status = ?5, done = ?6, total = ?7,
                     note = ?8, details = ?9, updated_at = ?10
                 WHERE id = ?1",
                params![
                    updated.id,
                    updated.conversation_id,
                    updated.parent_id,
                    updated.title,
                    enum_to_db(&updated.status, "tasks.status")?,
                    updated.done as i64,
                    updated.total as i64,
                    updated.note,
                    updated.details,
                    updated.updated_at
                ],
            )
            .map_err(|e| db_error("更新任务", e))?;
            Ok(updated)
        })
    }

    /// 删除任务（子任务经外键 ON DELETE CASCADE 递归清理）。
    pub fn delete_task(&self, id: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM tasks WHERE id = ?1", params![id])
                .map_err(|e| db_error("删除任务", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到任务 {id}")));
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// App settings
// ---------------------------------------------------------------------------

/// 带 schema 版本的 app_settings 记录（AppSetting 本身只有 key/value/updated_at）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedAppSetting {
    /// app_settings 行的 DTO（key/value/updated_at）。
    pub setting: AppSetting,
    /// value JSON 文本的 schema 版本。
    pub schema_version: u32,
}

fn app_setting_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(AppSetting, u32)> {
    Ok((AppSetting { key: row.get(0)?, value: row.get(1)?, updated_at: row.get(2)? }, row.get(3)?))
}

impl SqliteStore {
    /// 写一个 app setting（value 必须是合法 JSON 文本；schema 版本默认 1）。
    pub fn set_app_setting(&self, key: &str, value: &str) -> ServiceResult<AppSetting> {
        self.set_app_setting_versioned(key, value, JSON_SCHEMA_VERSION)
    }

    /// 写一个 app setting 并显式记录 value 的 schema_version（>0）。
    pub fn set_app_setting_versioned(
        &self,
        key: &str,
        value: &str,
        schema_version: u32,
    ) -> ServiceResult<AppSetting> {
        ensure_non_empty("app setting key", key)?;
        if schema_version == 0 {
            return Err(ServiceError::invalid_input("app setting schema_version 必须大于 0"));
        }
        serde_json::from_str::<serde_json::Value>(value)
            .map_err(|e| ServiceError::invalid_input(format!("app setting value 必须是合法 JSON：{e}")))?;
        let now = self.now();
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO app_settings (key, value, value_schema_version, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value,
                     value_schema_version = excluded.value_schema_version, updated_at = excluded.updated_at",
                params![key, value, schema_version, now],
            )
            .map_err(|e| db_error("写 app setting", e))?;
            Ok(AppSetting { key: key.to_owned(), value: value.to_owned(), updated_at: now })
        })
    }

    /// 读 app setting；不存在 NotFound。
    pub fn get_app_setting(&self, key: &str) -> ServiceResult<AppSetting> {
        self.get_app_setting_optional(key)?
            .ok_or_else(|| ServiceError::not_found(format!("找不到 app setting {key}")))
    }

    /// 读 app setting（不存在返回 None）。
    pub fn get_app_setting_optional(&self, key: &str) -> ServiceResult<Option<AppSetting>> {
        Ok(self.get_app_setting_versioned(key)?.map(|record| record.setting))
    }

    /// 读带 schema 版本的 app setting（不存在 None）。
    pub fn get_app_setting_versioned(&self, key: &str) -> ServiceResult<Option<VersionedAppSetting>> {
        let conn = self.lock_conn()?;
        let found = conn
            .query_row(
                "SELECT key, value, updated_at, value_schema_version FROM app_settings WHERE key = ?1",
                params![key],
                app_setting_from_row,
            )
            .optional()
            .map_err(|e| db_error("读 app setting", e))?;
        Ok(found.map(|(setting, schema_version)| VersionedAppSetting { setting, schema_version }))
    }

    /// 列出全部 app setting（按 key 升序）。
    pub fn list_app_settings(&self) -> ServiceResult<Vec<AppSetting>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT key, value, updated_at, value_schema_version FROM app_settings ORDER BY key ASC")
            .map_err(|e| db_error("列出 app setting", e))?;
        let rows = stmt.query_map([], app_setting_from_row).map_err(|e| db_error("列出 app setting", e))?;
        let mut out = Vec::new();
        for row in rows {
            let (setting, _) = row.map_err(|e| db_error("列出 app setting", e))?;
            out.push(setting);
        }
        Ok(out)
    }

    /// 删除 app setting；不存在 NotFound。
    pub fn delete_app_setting(&self, key: &str) -> ServiceResult<()> {
        self.with_tx(|tx| {
            let changed = tx
                .execute("DELETE FROM app_settings WHERE key = ?1", params![key])
                .map_err(|e| db_error("删除 app setting", e))?;
            if changed == 0 {
                return Err(ServiceError::not_found(format!("找不到 app setting {key}")));
            }
            Ok(())
        })
    }
}
impl SqliteStore {
    /// 当前连接的 journal_mode（应返回小写 "wal"）。
    pub fn journal_mode(&self) -> ServiceResult<String> {
        let conn = self.lock_conn()?;
        conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(|e| db_error("读取 journal_mode", e))
    }

    /// 当前连接是否启用了 foreign_keys。
    pub fn foreign_keys_enabled(&self) -> ServiceResult<bool> {
        let conn = self.lock_conn()?;
        let value: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .map_err(|e| db_error("读取 foreign_keys", e))?;
        Ok(value == 1)
    }

    /// 当前连接的 busy_timeout 毫秒数。
    pub fn busy_timeout_ms(&self) -> ServiceResult<u32> {
        let conn = self.lock_conn()?;
        let value: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .map_err(|e| db_error("读取 busy_timeout", e))?;
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;

    #[test]
    fn with_tx_rolls_back_when_closure_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(dir.path().join("rollback.db")).unwrap();
        let result: ServiceResult<()> = store.with_tx(|tx| {
            tx.execute("INSERT INTO app_settings (key, value, value_schema_version, updated_at) VALUES ('r1', '1', 1, 0)", []).unwrap();
            tx.execute("INSERT INTO app_settings (key, value, value_schema_version, updated_at) VALUES ('r2', '2', 1, 0)", []).unwrap();
            Err(ServiceError::conflict("模拟失败，应回滚"))
        });
        assert!(result.is_err());
        let count: i64 = store
            .lock_conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM app_settings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "出错后事务必须整体回滚");
    }

    #[test]
    fn with_tx_commits_when_closure_returns_ok() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(dir.path().join("commit.db")).unwrap();
        store.with_tx(|tx| {
            tx.execute("INSERT INTO app_settings (key, value, value_schema_version, updated_at) VALUES ('c1', '1', 1, 0)", []).unwrap();
            Ok(())
        }).unwrap();
        let count: i64 = store
            .lock_conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM app_settings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }
}
