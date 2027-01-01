//! 版本化 schema 迁移。每个 migration 在独立事务里执行并记入 schema_migrations。

pub(crate) type MigrationApply = fn(&rusqlite::Connection) -> rusqlite::Result<()>;

pub(crate) struct Migration {
    pub(crate) version: i64,
    pub(crate) name: &'static str,
    pub(crate) sql: &'static str,
    pub(crate) apply: Option<MigrationApply>,
    /// 重建被外键引用的表时需临时关闭 foreign_keys（事务内 PRAGMA 不生效）。
    pub(crate) foreign_keys_off: bool,
}

pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_schema",
        sql: INITIAL_SCHEMA,
        apply: None,
        foreign_keys_off: false,
    },
    Migration {
        version: 2,
        name: "seed_builtin_prompt_preset",
        sql: SEED_BUILTIN_PROMPT,
        apply: None,
        foreign_keys_off: false,
    },
    Migration {
        version: 3,
        name: "workflow_persistence",
        sql: WORKFLOW_PERSISTENCE,
        apply: None,
        foreign_keys_off: false,
    },
    Migration {
        version: 4,
        name: "rebrand_builtin_prompt_preset",
        sql: "",
        apply: Some(rebrand_builtin_prompt_preset),
        foreign_keys_off: false,
    },
    Migration {
        version: 5,
        name: "session_platform_metadata",
        sql: SESSION_PLATFORM_METADATA,
        apply: None,
        foreign_keys_off: false,
    },
    Migration {
        version: 6,
        name: "goal_rewind_backend",
        sql: GOAL_REWIND_BACKEND,
        apply: None,
        foreign_keys_off: false,
    },
    Migration {
        version: 7,
        name: "thinking_level_max",
        sql: CONVERSATIONS_THINKING_MAX,
        apply: None,
        foreign_keys_off: true,
    },
    Migration { version: 8, name: "subagents", sql: SUBAGENTS_SCHEMA, apply: None, foreign_keys_off: false },
    Migration {
        version: 9,
        name: "task_timeline",
        sql: "",
        apply: Some(migrate_task_timeline),
        foreign_keys_off: false,
    },
    Migration {
        version: 10,
        name: "mcp_tool_permissions",
        sql: MCP_TOOL_PERMISSIONS_SCHEMA,
        apply: None,
        foreign_keys_off: false,
    },
];

const MCP_TOOL_PERMISSIONS_SCHEMA: &str = r#"
CREATE TABLE mcp_tool_overrides (
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('global', 'workspace')),
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    capability_id TEXT NOT NULL REFERENCES capabilities(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL CHECK (length(tool_name) > 0),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    updated_at INTEGER NOT NULL,
    CHECK (
        (scope_kind = 'global' AND workspace_id IS NULL)
        OR (scope_kind = 'workspace' AND workspace_id IS NOT NULL AND length(trim(workspace_id)) > 0)
    )
);
CREATE UNIQUE INDEX ux_mcp_tool_overrides_target
    ON mcp_tool_overrides(scope_kind, COALESCE(workspace_id, ''), capability_id, tool_name);
CREATE INDEX idx_mcp_tool_overrides_capability ON mcp_tool_overrides(capability_id);
"#;

const INITIAL_SCHEMA: &str = r#"
CREATE TABLE workspaces (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    path TEXT NOT NULL UNIQUE CHECK (length(trim(path)) > 0),
    display_name TEXT NOT NULL CHECK (length(trim(display_name)) > 0),
    trusted INTEGER NOT NULL DEFAULT 0 CHECK (trusted IN (0, 1)),
    pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    last_opened_at INTEGER
);
CREATE INDEX idx_workspaces_list ON workspaces(pinned DESC, last_opened_at DESC, display_name);

CREATE TABLE prompt_presets (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    name TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (length(trim(name)) > 0),
    description TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL DEFAULT '',
    mode TEXT NOT NULL DEFAULT 'append' CHECK (mode IN ('append', 'replace')),
    is_builtin INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE providers (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    name TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (length(trim(name)) > 0),
    base_url TEXT NOT NULL,
    api TEXT NOT NULL CHECK (api IN ('openai-completions', 'openai-responses', 'anthropic-messages')),
    api_key_ref TEXT,
    default_model TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE models (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    model_id TEXT NOT NULL CHECK (length(trim(model_id)) > 0),
    context_window INTEGER NOT NULL CHECK (context_window > 0),
    max_output_tokens INTEGER NOT NULL CHECK (max_output_tokens > 0),
    input TEXT NOT NULL,
    reasoning_levels TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (provider_id, name)
);
CREATE INDEX idx_models_provider ON models(provider_id);

CREATE TABLE capabilities (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('skill', 'mcp')),
    name TEXT NOT NULL COLLATE NOCASE CHECK (length(trim(name)) > 0),
    description TEXT NOT NULL DEFAULT '',
    source_path TEXT NOT NULL DEFAULT '',
    version TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (kind, name)
);

CREATE TABLE groups (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    name TEXT NOT NULL COLLATE NOCASE CHECK (length(trim(name)) > 0),
    description TEXT NOT NULL DEFAULT '',
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('global', 'workspace')),
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (
        (scope_kind = 'global' AND workspace_id IS NULL)
        OR (scope_kind = 'workspace' AND workspace_id IS NOT NULL AND length(trim(workspace_id)) > 0)
    )
);
CREATE UNIQUE INDEX ux_groups_scope_name
    ON groups(scope_kind, COALESCE(workspace_id, ''), name COLLATE NOCASE);
CREATE INDEX idx_groups_workspace ON groups(workspace_id);

CREATE TABLE group_members (
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    capability_id TEXT NOT NULL REFERENCES capabilities(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, capability_id)
);
CREATE INDEX idx_group_members_capability ON group_members(capability_id);

CREATE TABLE scope_overrides (
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('global', 'workspace')),
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('capability', 'group')),
    target_id TEXT NOT NULL CHECK (length(target_id) > 0),
    value TEXT NOT NULL DEFAULT 'inherit' CHECK (value IN ('inherit', 'on', 'off')),
    updated_at INTEGER NOT NULL,
    CHECK (
        (scope_kind = 'global' AND workspace_id IS NULL)
        OR (scope_kind = 'workspace' AND workspace_id IS NOT NULL AND length(trim(workspace_id)) > 0)
    )
);
CREATE UNIQUE INDEX ux_scope_overrides_target
    ON scope_overrides(scope_kind, COALESCE(workspace_id, ''), target_kind, target_id);
CREATE INDEX idx_scope_overrides_target ON scope_overrides(target_kind, target_id);

CREATE TABLE conversations (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    title TEXT NOT NULL DEFAULT '',
    session_path TEXT,
    prompt_preset_id TEXT,
    model_ref TEXT,
    thinking TEXT CHECK (thinking IS NULL OR thinking IN ('off', 'minimal', 'low', 'medium', 'high', 'xhigh')),
    permission TEXT NOT NULL DEFAULT 'full_access'
        CHECK (permission IN ('read_only', 'workspace_write', 'full_access')),
    computer_use INTEGER NOT NULL DEFAULT 0 CHECK (computer_use IN (0, 1)),
    origin_kind TEXT NOT NULL DEFAULT 'main' CHECK (origin_kind IN ('main', 'side', 'subagent')),
    origin_conversation_id TEXT REFERENCES conversations(id) ON DELETE CASCADE,
    origin_after_entry_id TEXT,
    pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'idle'
        CHECK (status IN ('idle', 'starting', 'running', 'waiting_approval', 'stopping', 'error', 'suspended')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (
        (origin_kind = 'side' AND origin_conversation_id IS NOT NULL)
        OR (origin_kind <> 'side' AND origin_conversation_id IS NULL AND origin_after_entry_id IS NULL)
    )
);
CREATE INDEX idx_conversations_workspace ON conversations(workspace_id);
CREATE INDEX idx_conversations_list ON conversations(pinned DESC, updated_at DESC, id);
CREATE INDEX idx_conversations_origin ON conversations(origin_conversation_id);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'in_progress', 'blocked', 'done')),
    done INTEGER NOT NULL DEFAULT 0 CHECK (done >= 0),
    total INTEGER NOT NULL DEFAULT 0 CHECK (total >= 0),
    note TEXT NOT NULL DEFAULT '',
    details TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (done <= total)
);
CREATE INDEX idx_tasks_conversation ON tasks(conversation_id, created_at, id);
CREATE INDEX idx_tasks_parent ON tasks(parent_id);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY NOT NULL CHECK (length(trim(key)) > 0),
    value TEXT NOT NULL,
    value_schema_version INTEGER NOT NULL DEFAULT 1 CHECK (value_schema_version > 0),
    updated_at INTEGER NOT NULL
);
"#;

const SEED_BUILTIN_PROMPT: &str = r#"
INSERT OR IGNORE INTO prompt_presets
    (id, name, description, text, mode, is_builtin, created_at, updated_at)
VALUES
    ('pi-default', 'Pi 默认', '使用 pi 自带的系统提示词，不做覆写。', '', 'append', 1, 0, 0);
"#;

const JUST_DEFAULT_PROMPT_NAME: &str = "Just 默认";
const JUST_DEFAULT_PROMPT_DESCRIPTION: &str = "使用 Just 自带的系统提示词，不做覆写。";

/// v4：先为所有与 `Just 默认` NOCASE 冲突的非内置自定义预设确定性地改名，再更新内置
/// `pi-default` 行的显示名/说明。只改冲突自定义预设的 name（保留 id、说明、正文、模式、
/// 时间戳与引用）；内置行的其它字段与历史 v2 种子保持不变。
fn rebrand_builtin_prompt_preset(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let conflicting_ids = {
        let mut stmt = conn.prepare(
            "SELECT id FROM prompt_presets
             WHERE is_builtin = 0 AND name = ?1 COLLATE NOCASE
             ORDER BY id ASC",
        )?;
        let rows =
            stmt.query_map(rusqlite::params![JUST_DEFAULT_PROMPT_NAME], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in conflicting_ids {
        let mut suffix: u64 = 2;
        let candidate = loop {
            let candidate = format!("{JUST_DEFAULT_PROMPT_NAME}（自定义 {suffix}）");
            let taken: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM prompt_presets WHERE name = ?1 COLLATE NOCASE)",
                rusqlite::params![candidate],
                |row| row.get(0),
            )?;
            if !taken {
                break candidate;
            }
            suffix = suffix.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)?;
        };
        let changed = conn.execute(
            "UPDATE prompt_presets SET name = ?1 WHERE id = ?2 AND is_builtin = 0",
            rusqlite::params![candidate, id],
        )?;
        if changed != 1 {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    conn.execute(
        "UPDATE prompt_presets SET name = ?1, description = ?2
         WHERE id = 'pi-default' AND is_builtin = 1",
        rusqlite::params![JUST_DEFAULT_PROMPT_NAME, JUST_DEFAULT_PROMPT_DESCRIPTION],
    )?;
    Ok(())
}

/// v5（JA-25）：工作区外观（颜色/图标）与会话状态点（未读/最后一回合结果）。
///
/// 只做 ALTER TABLE ADD COLUMN，不重写旧行：旧工作区 color/icon 为 NULL（使用默认外观），
/// 旧会话 unread=0、last_turn_outcome=NULL（从未运行，灰点）。所有新列均有默认值，旧库无损升级。
const SESSION_PLATFORM_METADATA: &str = r#"
ALTER TABLE workspaces ADD COLUMN color TEXT;
ALTER TABLE workspaces ADD COLUMN icon TEXT;
ALTER TABLE conversations ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;
ALTER TABLE conversations ADD COLUMN last_turn_outcome TEXT;
"#;

/// v6（JA-30）：Goal 目标（每会话唯一）+ 回退标记 + 文件检查点。
///
/// 全部为新建表/索引，旧库无损升级：旧会话没有目标（get_goal=None）、没有回退标记、没有文件检查点。
const GOAL_REWIND_BACKEND: &str = r#"
CREATE TABLE goals (
    conversation_id TEXT PRIMARY KEY NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    id TEXT NOT NULL UNIQUE CHECK (length(trim(id)) > 0),
    objective TEXT NOT NULL CHECK (length(trim(objective)) > 0),
    phase TEXT NOT NULL CHECK (phase IN ('active', 'paused', 'blocked', 'complete')),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    rounds_started INTEGER NOT NULL DEFAULT 0 CHECK (rounds_started >= 0),
    max_rounds INTEGER NOT NULL CHECK (max_rounds BETWEEN 1 AND 256),
    blocked_reason_json TEXT,
    last_error TEXT,
    stop_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (rounds_started <= max_rounds),
    CHECK ((phase = 'blocked') = (blocked_reason_json IS NOT NULL))
);

CREATE TABLE goal_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    goal_id TEXT NOT NULL CHECK (length(trim(goal_id)) > 0),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    operation TEXT NOT NULL CHECK (operation IN (
        'create', 'edit', 'pause', 'resume', 'complete', 'block', 'clear',
        'round_started', 'round_rolled_back', 'disarm'
    )),
    snapshot_json TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_goal_history_conversation ON goal_history(conversation_id, id ASC);

CREATE TABLE rewind_markers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    target_user_entry_id TEXT NOT NULL CHECK (length(trim(target_user_entry_id)) > 0),
    target_pi_entry_id TEXT,
    target_round_index INTEGER NOT NULL CHECK (target_round_index >= 1),
    target_text TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('conversation', 'conversation_and_files')),
    hidden_entry_ids_json TEXT NOT NULL,
    hidden_turn_ids_json TEXT NOT NULL DEFAULT '[]',
    files_json TEXT NOT NULL DEFAULT '{}',
    session_path_before TEXT,
    session_path_after TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_rewind_markers_conversation ON rewind_markers(conversation_id, id ASC);
CREATE UNIQUE INDEX ux_rewind_markers_target ON rewind_markers(conversation_id, target_user_entry_id);

CREATE TABLE file_tracking (
    conversation_id TEXT NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    path TEXT NOT NULL CHECK (length(trim(path)) > 0),
    baseline_exists INTEGER NOT NULL CHECK (baseline_exists IN (0, 1)),
    baseline_blob TEXT,
    baseline_size INTEGER CHECK (baseline_size IS NULL OR baseline_size >= 0),
    first_touch_at INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, path),
    CHECK ((baseline_exists = 0 AND baseline_blob IS NULL AND baseline_size IS NULL)
        OR (baseline_exists = 1 AND baseline_size IS NOT NULL))
);

CREATE TABLE file_blobs (
    conversation_id TEXT NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    hash TEXT NOT NULL CHECK (length(hash) = 64),
    content BLOB NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, hash)
);

CREATE TABLE file_checkpoints (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL
        REFERENCES conversations(id) ON DELETE CASCADE CHECK (length(trim(conversation_id)) > 0),
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    user_entry_id TEXT NOT NULL CHECK (length(trim(user_entry_id)) > 0),
    turn_id INTEGER NOT NULL CHECK (turn_id >= 0),
    created_at INTEGER NOT NULL,
    UNIQUE (conversation_id, sequence),
    UNIQUE (conversation_id, user_entry_id)
);
CREATE INDEX idx_file_checkpoints_conversation ON file_checkpoints(conversation_id, sequence ASC);

CREATE TABLE file_checkpoint_entries (
    checkpoint_id INTEGER NOT NULL REFERENCES file_checkpoints(id) ON DELETE CASCADE,
    path TEXT NOT NULL CHECK (length(trim(path)) > 0),
    exists_flag INTEGER NOT NULL CHECK (exists_flag IN (0, 1)),
    blob_hash TEXT,
    size INTEGER CHECK (size IS NULL OR size >= 0),
    PRIMARY KEY (checkpoint_id, path),
    CHECK ((exists_flag = 0 AND blob_hash IS NULL AND size IS NULL)
        OR (exists_flag = 1 AND size IS NOT NULL))
);
"#;

/// v7：对话 thinking 档位补充 `max`。SQLite 不能修改 CHECK，只能重建表；重建期间必须关闭
/// foreign_keys，否则 DROP TABLE conversations 会触发子表级联删除。
const CONVERSATIONS_THINKING_MAX: &str = r#"
CREATE TABLE conversations_new (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    title TEXT NOT NULL DEFAULT '',
    session_path TEXT,
    prompt_preset_id TEXT,
    model_ref TEXT,
    thinking TEXT CHECK (thinking IS NULL OR thinking IN ('off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max')),
    permission TEXT NOT NULL DEFAULT 'full_access'
        CHECK (permission IN ('read_only', 'workspace_write', 'full_access')),
    computer_use INTEGER NOT NULL DEFAULT 0 CHECK (computer_use IN (0, 1)),
    origin_kind TEXT NOT NULL DEFAULT 'main' CHECK (origin_kind IN ('main', 'side', 'subagent')),
    origin_conversation_id TEXT REFERENCES conversations(id) ON DELETE CASCADE,
    origin_after_entry_id TEXT,
    pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'idle'
        CHECK (status IN ('idle', 'starting', 'running', 'waiting_approval', 'stopping', 'error', 'suspended')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    unread INTEGER NOT NULL DEFAULT 0,
    last_turn_outcome TEXT,
    CHECK (
        (origin_kind = 'side' AND origin_conversation_id IS NOT NULL)
        OR (origin_kind <> 'side' AND origin_conversation_id IS NULL AND origin_after_entry_id IS NULL)
    )
);
INSERT INTO conversations_new
    (id, workspace_id, title, session_path, prompt_preset_id, model_ref, thinking, permission,
     computer_use, origin_kind, origin_conversation_id, origin_after_entry_id, pinned, archived,
     status, created_at, updated_at, unread, last_turn_outcome)
SELECT id, workspace_id, title, session_path, prompt_preset_id, model_ref, thinking, permission,
       computer_use, origin_kind, origin_conversation_id, origin_after_entry_id, pinned, archived,
       status, created_at, updated_at, unread, last_turn_outcome
FROM conversations;
DROP TABLE conversations;
ALTER TABLE conversations_new RENAME TO conversations;
CREATE INDEX idx_conversations_workspace ON conversations(workspace_id);
CREATE INDEX idx_conversations_list ON conversations(pinned DESC, updated_at DESC, id);
CREATE INDEX idx_conversations_origin ON conversations(origin_conversation_id);
"#;

/// v8：DSH 式异步子代理元数据（子会话仍保存在 conversations，origin_kind='subagent'）。
const SUBAGENTS_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS subagents (
    conversation_id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
    root_conversation_id TEXT NOT NULL,
    parent_conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    depth INTEGER NOT NULL,
    agent_type TEXT NOT NULL DEFAULT 'subagent',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_turn_completed INTEGER,
    last_turn_ended_at INTEGER,
    UNIQUE(parent_conversation_id, name)
);
CREATE INDEX IF NOT EXISTS idx_subagents_parent ON subagents(parent_conversation_id);
CREATE INDEX IF NOT EXISTS idx_subagents_root ON subagents(root_conversation_id);
"#;

const WORKFLOW_PERSISTENCE: &str = r#"
CREATE TABLE flow_maps (
    workspace_id TEXT PRIMARY KEY NOT NULL
        REFERENCES workspaces(id) ON DELETE CASCADE
        CHECK (length(trim(workspace_id)) > 0),
    document_json TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_flow_maps_updated ON flow_maps(updated_at DESC, workspace_id ASC);

CREATE TABLE flow_runs (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    workspace_id TEXT NOT NULL
        REFERENCES workspaces(id) ON DELETE CASCADE
        CHECK (length(trim(workspace_id)) > 0),
    snapshot_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running', 'waiting_for_user', 'paused', 'interrupted', 'completed', 'stopped')),
    reason TEXT,
    round INTEGER NOT NULL DEFAULT 0 CHECK (round >= 0),
    max_rounds INTEGER NOT NULL DEFAULT 32 CHECK (max_rounds >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    finished_at INTEGER
);
CREATE UNIQUE INDEX ux_flow_runs_active_workspace ON flow_runs(workspace_id)
    WHERE status IN ('running', 'waiting_for_user', 'paused', 'interrupted');
CREATE INDEX idx_flow_runs_workspace_history ON flow_runs(workspace_id, created_at DESC, id ASC);
CREATE INDEX idx_flow_runs_status_history ON flow_runs(status, created_at DESC, id ASC);

CREATE TABLE flow_checkpoints (
    run_id TEXT NOT NULL
        REFERENCES flow_runs(id) ON DELETE CASCADE
        CHECK (length(trim(run_id)) > 0),
    sequence INTEGER NOT NULL CHECK (sequence >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('agent_turn', 'dispatch', 'prompt_delivery', 'merge', 'judge', 'loader_contribution', 'plugin_result')),
    node_id TEXT,
    round_id TEXT,
    attempt_id TEXT,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, sequence),
    CHECK (node_id IS NULL OR length(trim(node_id)) > 0),
    CHECK (round_id IS NULL OR length(trim(round_id)) > 0),
    CHECK (attempt_id IS NULL OR length(trim(attempt_id)) > 0)
);
CREATE UNIQUE INDEX ux_flow_checkpoints_attempt_kind ON flow_checkpoints(run_id, kind, attempt_id)
    WHERE attempt_id IS NOT NULL;
CREATE INDEX idx_flow_checkpoints_run_order ON flow_checkpoints(run_id, sequence ASC);
CREATE INDEX idx_flow_checkpoints_run_attempt ON flow_checkpoints(run_id, attempt_id) WHERE attempt_id IS NOT NULL;

CREATE TABLE flow_deliveries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL
        REFERENCES flow_runs(id) ON DELETE CASCADE
        CHECK (length(trim(run_id)) > 0),
    round_id TEXT NOT NULL DEFAULT '',
    target TEXT NOT NULL DEFAULT '',
    edge_id TEXT NOT NULL DEFAULT '',
    attempt_id TEXT NOT NULL DEFAULT '',
    node_id TEXT,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK (target <> '' OR edge_id <> '' OR attempt_id <> ''),
    CHECK (node_id IS NULL OR length(trim(node_id)) > 0)
);
CREATE UNIQUE INDEX ux_flow_deliveries_target ON flow_deliveries(run_id, round_id, target) WHERE target <> '';
CREATE UNIQUE INDEX ux_flow_deliveries_edge ON flow_deliveries(run_id, round_id, edge_id) WHERE edge_id <> '';
CREATE UNIQUE INDEX ux_flow_deliveries_attempt ON flow_deliveries(run_id, round_id, attempt_id) WHERE attempt_id <> '';
CREATE INDEX idx_flow_deliveries_run_order ON flow_deliveries(run_id, created_at ASC, id ASC);

CREATE TABLE flow_node_attempts (
    attempt_id TEXT PRIMARY KEY NOT NULL CHECK (length(trim(attempt_id)) > 0),
    run_id TEXT NOT NULL
        REFERENCES flow_runs(id) ON DELETE CASCADE
        CHECK (length(trim(run_id)) > 0),
    node_id TEXT NOT NULL CHECK (length(trim(node_id)) > 0),
    round_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('idle', 'waiting_input', 'running', 'waiting_user', 'completed', 'skipped', 'bypassed', 'failed', 'interrupted')),
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    error TEXT,
    CHECK (round_id IS NULL OR length(trim(round_id)) > 0)
);
CREATE INDEX idx_flow_node_attempts_run ON flow_node_attempts(run_id, node_id, started_at ASC, attempt_id ASC);
CREATE INDEX idx_flow_node_attempts_run_status ON flow_node_attempts(run_id, status);
"#;

/// 时间线四表（v9；会话的 active_timeline_tree_id 列由 `migrate_task_timeline` 按需添加，兼容过渡库）。
const TASK_TIMELINE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS timeline_trees (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_timeline_trees_conv ON timeline_trees(conversation_id);
CREATE TABLE IF NOT EXISTS timeline_tasks (
  tree_id TEXT NOT NULL REFERENCES timeline_trees(id) ON DELETE CASCADE,
  id TEXT NOT NULL,
  parent_id TEXT,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL CHECK(status IN ('pending','active','paused','blocked','done','retired')),
  done_completed INTEGER NOT NULL DEFAULT 0,
  done_total INTEGER NOT NULL DEFAULT 1,
  weight REAL NOT NULL DEFAULT 1.0,
  remaining_ms INTEGER,
  mode TEXT NOT NULL DEFAULT 'serial' CHECK(mode IN ('serial','parallel')),
  note TEXT NOT NULL DEFAULT '',
  details TEXT NOT NULL DEFAULT '',
  priority TEXT CHECK(priority IN ('P0','P1','P2','P3') OR priority IS NULL),
  history_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY(tree_id, id)
);
CREATE INDEX IF NOT EXISTS idx_timeline_tasks_parent ON timeline_tasks(tree_id, parent_id);
CREATE TABLE IF NOT EXISTS timeline_annotations (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  target_kind TEXT NOT NULL CHECK(target_kind IN ('tree','task','report')),
  target_tree_id TEXT,
  target_task_id TEXT,
  target_report_id TEXT,
  text TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  reply_text TEXT,
  reply_created_at INTEGER,
  control_action TEXT CHECK(control_action IN ('pause','resume') OR control_action IS NULL),
  control_delivery TEXT,
  control_outcome_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_timeline_annotations_conv ON timeline_annotations(conversation_id);
CREATE TABLE IF NOT EXISTS timeline_reports (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  tree_id TEXT NOT NULL,
  level INTEGER NOT NULL,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  policy TEXT NOT NULL DEFAULT '',
  children_json TEXT NOT NULL DEFAULT '[]',
  source TEXT NOT NULL DEFAULT 'model' CHECK(source IN ('model','no-activity')),
  tool_count INTEGER NOT NULL DEFAULT 0,
  covered INTEGER NOT NULL DEFAULT 0,
  context_seq INTEGER,
  work_ms INTEGER,
  ranges_json TEXT NOT NULL DEFAULT '[]',
  summary_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_timeline_reports_conv ON timeline_reports(conversation_id, end_ms);
"#;

/// 建时间线表并迁移旧任务板。旧 `tasks` 表只读保留。
fn migrate_task_timeline(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    // 过渡兼容：工单 04 的分支曾把 task_timeline 单独编号为 v8（当时还没有 subagents v8）。
    // 这类库已经存在 active_timeline_tree_id 与时间线四表，并且没有 subagents 表；
    // 集成后 v8=subagents、v9=task_timeline，因此在此补齐 subagents、归一化迁移记录，并避免重复建列/重复迁移旧任务。
    let legacy_v8_timeline: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 8 AND name = 'task_timeline')",
        [],
        |row| row.get(0),
    )?;
    conn.execute_batch(SUBAGENTS_SCHEMA)?;
    if legacy_v8_timeline {
        conn.execute(
            "UPDATE schema_migrations SET name = 'subagents' WHERE version = 8 AND name = 'task_timeline'",
            [],
        )?;
    }
    let has_active_timeline: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'active_timeline_tree_id')",
        [],
        |row| row.get(0),
    )?;
    if !has_active_timeline {
        conn.execute_batch("ALTER TABLE conversations ADD COLUMN active_timeline_tree_id TEXT;")?;
    }
    conn.execute_batch(TASK_TIMELINE_SCHEMA)?;
    if legacy_v8_timeline {
        // 过渡版本在它的 v8 中已经执行过旧 tasks → 时间线迁移；这里不再重复生成 tree-history-*。
        return Ok(());
    }
    let mut conversations: Vec<String> = Vec::new();
    {
        let mut stmt =
            conn.prepare("SELECT DISTINCT conversation_id FROM tasks ORDER BY conversation_id ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            conversations.push(row?);
        }
    }
    for (index, conversation_id) in conversations.iter().enumerate() {
        let tree_id = format!("tree-history-{:04}", index + 1);
        let (min_created, max_updated): (i64, i64) = conn.query_row(
            "SELECT COALESCE(MIN(created_at), 0), COALESCE(MAX(updated_at), 0)
             FROM tasks WHERE conversation_id = ?1",
            [conversation_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        conn.execute(
            "INSERT INTO timeline_trees (id, conversation_id, title, description, created_at, updated_at)
             VALUES (?1, ?2, '历史任务', '', ?3, ?4)",
            rusqlite::params![tree_id, conversation_id, min_created, max_updated],
        )?;
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, title, status, done, total, note, details, created_at, updated_at
             FROM tasks WHERE conversation_id = ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([conversation_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
            ))
        })?;
        let mut insert = conn.prepare(
            "INSERT INTO timeline_tasks
                (tree_id, id, parent_id, title, description, status, done_completed, done_total,
                 weight, remaining_ms, mode, note, details, priority, history_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?7, 1.0, NULL, 'serial', ?8, ?9, NULL, '[]', ?10, ?11)",
        )?;
        for row in rows {
            let (id, parent_id, title, old_status, done, total, note, details, created_at, updated_at) = row?;
            let status = match old_status.as_str() {
                "in_progress" => "active",
                "blocked" => "blocked",
                "done" => "done",
                _ => "pending",
            };
            let total = total.max(1);
            let completed = if status == "done" { total.max(done.min(total)) } else { done.clamp(0, total) };
            let completed = if status == "done" { total } else { completed };
            insert.execute(rusqlite::params![
                tree_id, id, parent_id, title, status, completed, total, note, details, created_at,
                updated_at
            ])?;
        }
        conn.execute(
            "UPDATE conversations SET active_timeline_tree_id = ?1
             WHERE id = ?2 AND active_timeline_tree_id IS NULL",
            rusqlite::params![tree_id, conversation_id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{SqliteStore, SCHEMA_VERSION};
    use just_flow_core::WorkflowDocument;

    #[test]
    fn upgrade_from_v2_preserves_old_data_and_enables_workflow_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 2) {
                conn.execute_batch(migration.sql).unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-old', 'D:/old', '旧工作区', 1, 0, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations (id, workspace_id, title, created_at, updated_at)
                 VALUES ('conv-old', 'ws-old', '旧对话', 1, 2)",
                [],
            )
            .unwrap();
        }

        let mut store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let migrations = store.list_schema_migrations().unwrap();
        assert_eq!(
            migrations.iter().map(|migration| migration.name.as_str()).collect::<Vec<_>>(),
            vec![
                "initial_schema",
                "seed_builtin_prompt_preset",
                "workflow_persistence",
                "rebrand_builtin_prompt_preset",
                "session_platform_metadata",
                "goal_rewind_backend",
                "thinking_level_max",
                "subagents",
                "task_timeline",
                "mcp_tool_permissions",
            ]
        );
        assert_eq!(store.get_workspace("ws-old").unwrap().display_name, "旧工作区");
        assert_eq!(store.get_conversation("conv-old").unwrap().title, "旧对话");
        let builtin = store.get_prompt_preset("pi-default").unwrap();
        assert_eq!(builtin.name, "Just 默认");
        assert_eq!(builtin.description, "使用 Just 自带的系统提示词，不做覆写。");

        let document = WorkflowDocument::new();
        assert_eq!(store.save_graph("ws-old", 0, &document).unwrap(), 1);
        let loaded = store.load_graph("ws-old").unwrap().unwrap();
        assert_eq!(loaded.revision, 1);
        assert!(loaded.nodes.is_empty());

        drop(store);
        let reopened = SqliteStore::open(&path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 10);
        assert_eq!(reopened.load_graph("ws-old").unwrap().unwrap(), loaded);
        assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
    }

    #[test]
    fn upgrade_from_v3_rebrands_builtin_prompt_and_preserves_other_data() {
        use just_contracts::PromptMode;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v3.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 3) {
                conn.execute_batch(migration.sql).unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            // 真实 v3 库的旧种子：'Pi 默认' / '使用 pi 自带的系统提示词，不做覆写。'。
            let legacy: (String, String) = conn
                .query_row(
                    "SELECT name, description FROM prompt_presets WHERE id = 'pi-default'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(legacy.0, "Pi 默认");
            assert_eq!(legacy.1, "使用 pi 自带的系统提示词，不做覆写。");
            // 给内置行设置可区分的非品牌字段，证明 v4 只动 name/description。
            conn.execute(
                "UPDATE prompt_presets SET created_at = 111, updated_at = 222 WHERE id = 'pi-default'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO prompt_presets
                    (id, name, description, text, mode, is_builtin, created_at, updated_at)
                 VALUES ('custom-old', '旧版自定义', '旧说明', '旧正文', 'replace', 0, 333, 444)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-old', 'D:/old', '旧工作区', 1, 0, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations (id, workspace_id, title, created_at, updated_at)
                 VALUES ('conv-old', 'ws-old', '旧对话', 1, 2)",
                [],
            )
            .unwrap();
        }

        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        assert_eq!(SCHEMA_VERSION, 10);
        assert_eq!(
            store
                .list_schema_migrations()
                .unwrap()
                .iter()
                .map(|migration| (migration.version, migration.name.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "initial_schema"),
                (2, "seed_builtin_prompt_preset"),
                (3, "workflow_persistence"),
                (4, "rebrand_builtin_prompt_preset"),
                (5, "session_platform_metadata"),
                (6, "goal_rewind_backend"),
                (7, "thinking_level_max"),
                (8, "subagents"),
                (9, "task_timeline"),
                (10, "mcp_tool_permissions"),
            ]
        );

        let builtin = store.get_prompt_preset("pi-default").unwrap();
        assert_eq!(builtin.id, "pi-default");
        assert_eq!(builtin.name, "Just 默认");
        assert_eq!(builtin.description, "使用 Just 自带的系统提示词，不做覆写。");
        assert!(builtin.is_builtin);
        assert_eq!(builtin.text, "");
        assert_eq!(builtin.mode, PromptMode::Append);
        assert_eq!(builtin.created_at, 111);
        assert_eq!(builtin.updated_at, 222);

        let custom = store.get_prompt_preset("custom-old").unwrap();
        assert_eq!(custom.id, "custom-old");
        assert_eq!(custom.name, "旧版自定义");
        assert_eq!(custom.description, "旧说明");
        assert_eq!(custom.text, "旧正文");
        assert_eq!(custom.mode, PromptMode::Replace);
        assert!(!custom.is_builtin);
        assert_eq!(custom.created_at, 333);
        assert_eq!(custom.updated_at, 444);
        assert_eq!(store.get_workspace("ws-old").unwrap().display_name, "旧工作区");
        assert_eq!(store.get_conversation("conv-old").unwrap().title, "旧对话");

        drop(store);
        let reopened = SqliteStore::open(&path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 10);
        assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
        assert_eq!(reopened.get_prompt_preset("pi-default").unwrap(), builtin);
        assert_eq!(reopened.get_prompt_preset("custom-old").unwrap(), custom);
    }

    /// 构造一个真实 v3 数据库：执行 v1~v3 原始 SQL 并写入 schema_migrations，内置行仍是旧品牌种子。
    fn open_v3_fixture(path: &std::path::Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                applied_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 3) {
            assert!(migration.apply.is_none(), "v1~v3 应保持纯 SQL 历史迁移");
            conn.execute_batch(migration.sql).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![migration.version, migration.name, 0],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn upgrade_from_v3_resolves_just_default_custom_name_conflicts() {
        use just_contracts::PromptMode;

        // 真实 v3 库的 name 是 COLLATE NOCASE UNIQUE，同一库最多出现一个与“Just 默认”NOCASE
        // 相等的自定义预设；三种大小写都必须能升级成功。另预置占用候选后缀 2/3 的自定义
        // 预设（含大小写变体），验证循环探测与 NOCASE 检查，最终落到“Just 默认（自定义 4）”。
        let cases: [(&str, &[&str], &str); 3] = [
            ("Just 默认", &[], "Just 默认（自定义 2）"),
            ("just 默认", &["JUST 默认（自定义 2）", "just 默认（自定义 3）"], "Just 默认（自定义 4）"),
            ("JUST 默认", &["Just 默认（自定义 2）"], "Just 默认（自定义 3）"),
        ];
        for (index, (conflict_name, reserved, expected_name)) in cases.iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(format!("v3-conflict-{index}.db"));
            {
                let conn = open_v3_fixture(&path);
                for (ridx, name) in reserved.iter().enumerate() {
                    conn.execute(
                        "INSERT INTO prompt_presets
                            (id, name, description, text, mode, is_builtin, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 'append', 0, ?5, ?6)",
                        rusqlite::params![
                            format!("reserved-{ridx}"),
                            *name,
                            format!("保留说明 {ridx}"),
                            format!("保留正文 {ridx}"),
                            11_i64 + ridx as i64,
                            21_i64 + ridx as i64,
                        ],
                    )
                    .unwrap();
                }
                conn.execute(
                    "INSERT INTO prompt_presets
                        (id, name, description, text, mode, is_builtin, created_at, updated_at)
                     VALUES ('conflict-custom', ?1, '冲突说明', '冲突正文', 'replace', 0, 101, 202)",
                    rusqlite::params![*conflict_name],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                     VALUES ('ws-old', 'D:/old', '旧工作区', 1, 0, NULL)",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO conversations
                        (id, workspace_id, title, prompt_preset_id, created_at, updated_at)
                     VALUES ('conv-ref', 'ws-old', '引用冲突预设', 'conflict-custom', 1, 2)",
                    [],
                )
                .unwrap();
            }

            let store = SqliteStore::open(&path).unwrap_or_else(|err| {
                panic!("v3 含自定义 {conflict_name:?} 的库升级失败：{err}");
            });
            assert_eq!(store.schema_version().unwrap(), 10);
            assert_eq!(store.list_schema_migrations().unwrap().len(), 10);
            let builtin = store.get_prompt_preset("pi-default").unwrap();
            assert_eq!(builtin.id, "pi-default");
            assert_eq!(builtin.name, "Just 默认");
            assert_eq!(builtin.description, "使用 Just 自带的系统提示词，不做覆写。");
            assert!(builtin.is_builtin);
            assert_eq!(builtin.text, "");
            assert_eq!(builtin.mode, PromptMode::Append);
            assert_eq!(builtin.created_at, 0);
            assert_eq!(builtin.updated_at, 0);

            let renamed = store.get_prompt_preset("conflict-custom").unwrap();
            assert_eq!(renamed.id, "conflict-custom");
            assert_eq!(renamed.name, *expected_name);
            assert_eq!(renamed.description, "冲突说明");
            assert_eq!(renamed.text, "冲突正文");
            assert_eq!(renamed.mode, PromptMode::Replace);
            assert!(!renamed.is_builtin);
            assert_eq!(renamed.created_at, 101);
            assert_eq!(renamed.updated_at, 202);

            for (ridx, name) in reserved.iter().enumerate() {
                let kept = store.get_prompt_preset(&format!("reserved-{ridx}")).unwrap();
                assert_eq!(kept.name, *name, "仅必要改名：不冲突的既有预设应保持原名");
                assert_eq!(kept.description, format!("保留说明 {ridx}"));
                assert_eq!(kept.text, format!("保留正文 {ridx}"));
                assert_eq!(kept.mode, PromptMode::Append);
                assert!(!kept.is_builtin);
                assert_eq!(kept.created_at, 11_i64 + ridx as i64);
                assert_eq!(kept.updated_at, 21_i64 + ridx as i64);
            }
            let conversation = store.get_conversation("conv-ref").unwrap();
            assert_eq!(conversation.prompt_preset_id.as_deref(), Some("conflict-custom"));
            assert_eq!(store.get_workspace("ws-old").unwrap().display_name, "旧工作区");
            assert_eq!(store.list_prompt_presets().unwrap().len(), reserved.len() + 2);

            // 重复 open 不重跑迁移，显示名、字段与引用保持稳定。
            drop(store);
            let reopened = SqliteStore::open(&path).unwrap();
            assert_eq!(reopened.schema_version().unwrap(), 10);
            assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
            assert_eq!(reopened.get_prompt_preset("conflict-custom").unwrap(), renamed);
            assert_eq!(reopened.get_prompt_preset("pi-default").unwrap(), builtin);
            assert_eq!(reopened.get_conversation("conv-ref").unwrap(), conversation);
            assert_eq!(reopened.list_prompt_presets().unwrap().len(), reserved.len() + 2);
            drop(reopened);
            let reopened_again = SqliteStore::open(&path).unwrap();
            assert_eq!(reopened_again.get_prompt_preset("conflict-custom").unwrap(), renamed);
            assert_eq!(reopened_again.list_prompt_presets().unwrap().len(), reserved.len() + 2);
        }
    }

    #[test]
    fn upgrade_from_v4_adds_session_platform_columns_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v4.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 4) {
                if let Some(apply) = migration.apply {
                    apply(&conn).unwrap();
                } else {
                    conn.execute_batch(migration.sql).unwrap();
                }
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-old', 'D:/old', '旧工作区', 1, 1, 1234)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, session_path, prompt_preset_id, model_ref, thinking, permission,
                     computer_use, origin_kind, pinned, archived, status, created_at, updated_at)
                 VALUES ('conv-old', 'ws-old', '旧对话', 'D:/x/session.jsonl', 'pi-default', NULL, 'low',
                         'workspace_write', 1, 'main', 1, 1, 'idle', 1, 2)",
                [],
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        let ws = store.get_workspace("ws-old").unwrap();
        assert_eq!(ws.display_name, "旧工作区");
        assert!(ws.trusted && ws.pinned);
        assert_eq!(ws.last_opened_at, Some(1234));
        assert_eq!(ws.color, None);
        assert_eq!(ws.icon, None);
        let conv = store.get_conversation("conv-old").unwrap();
        assert_eq!(conv.title, "旧对话");
        assert_eq!(conv.session_path.as_deref(), Some("D:/x/session.jsonl"));
        assert_eq!(conv.prompt_preset_id.as_deref(), Some("pi-default"));
        assert_eq!(conv.thinking.as_deref(), Some("low"));
        assert!(conv.computer_use && conv.pinned && conv.archived);
        assert!(!conv.unread, "旧会话默认已读");
        assert_eq!(conv.last_turn_outcome, None, "旧会话默认从未运行（灰点）");
        drop(store);
        let reopened = SqliteStore::open(&path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 10);
        assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
        assert_eq!(reopened.get_workspace("ws-old").unwrap(), ws);
        assert_eq!(reopened.get_conversation("conv-old").unwrap(), conv);
    }

    #[test]
    fn rebrand_migration_handles_multiple_conflicting_rows_deterministically() {
        // 标准 v3 schema 的 NOCASE UNIQUE 让同一 DB 最多只有一个基础名冲突；这里用无 UNIQUE
        // 的内存表直接验证迁移函数对“多个冲突行”的防御性处理：按 id 升序确定性分配，并跳过
        // 已占用候选名（含大小写变体）。
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE prompt_presets (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL COLLATE NOCASE,
                description TEXT NOT NULL DEFAULT '',
                text TEXT NOT NULL DEFAULT '',
                mode TEXT NOT NULL DEFAULT 'append',
                is_builtin INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO prompt_presets
                (id, name, description, text, mode, is_builtin, created_at, updated_at)
             VALUES
                ('pi-default', 'Pi 默认', '使用 pi 自带的系统提示词，不做覆写。', '', 'append', 1, 0, 0),
                ('reserved-2', 'JUST 默认（自定义 2）', '保留说明', '保留正文', 'append', 0, 11, 12),
                ('c-a', 'Just 默认', '说明 A', '正文 A', 'replace', 0, 101, 102),
                ('c-b', 'just 默认', '说明 B', '正文 B', 'append', 0, 103, 104),
                ('c-c', 'JUST 默认', '说明 C', '正文 C', 'replace', 0, 105, 106);",
        )
        .unwrap();

        rebrand_builtin_prompt_preset(&conn).unwrap();
        let builtin: (String, String, i64) = conn
            .query_row(
                "SELECT name, description, is_builtin FROM prompt_presets WHERE id = 'pi-default'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(builtin.0, "Just 默认");
        assert_eq!(builtin.1, "使用 Just 自带的系统提示词，不做覆写。");
        assert_eq!(builtin.2, 1);

        for (id, expected_name, description, text, mode, created, updated) in [
            ("c-a", "Just 默认（自定义 3）", "说明 A", "正文 A", "replace", 101_i64, 102_i64),
            ("c-b", "Just 默认（自定义 4）", "说明 B", "正文 B", "append", 103_i64, 104_i64),
            ("c-c", "Just 默认（自定义 5）", "说明 C", "正文 C", "replace", 105_i64, 106_i64),
        ] {
            let row: (String, String, String, String, i64, i64, i64) = conn
                .query_row(
                    "SELECT name, description, text, mode, is_builtin, created_at, updated_at
                     FROM prompt_presets WHERE id = ?1",
                    [id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(
                row,
                (
                    expected_name.to_owned(),
                    description.to_owned(),
                    text.to_owned(),
                    mode.to_owned(),
                    0,
                    created,
                    updated
                ),
                "{id}"
            );
        }
        let reserved: String = conn
            .query_row("SELECT name FROM prompt_presets WHERE id = 'reserved-2'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(reserved, "JUST 默认（自定义 2）");

        // 再次执行不改变已迁移结果（幂等）。
        rebrand_builtin_prompt_preset(&conn).unwrap();
        let after: Vec<(String, String)> = {
            let mut stmt = conn.prepare("SELECT id, name FROM prompt_presets ORDER BY id ASC").unwrap();
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            after,
            vec![
                ("c-a".to_owned(), "Just 默认（自定义 3）".to_owned()),
                ("c-b".to_owned(), "Just 默认（自定义 4）".to_owned()),
                ("c-c".to_owned(), "Just 默认（自定义 5）".to_owned()),
                ("pi-default".to_owned(), "Just 默认".to_owned()),
                ("reserved-2".to_owned(), "JUST 默认（自定义 2）".to_owned()),
            ]
        );
    }

    #[test]
    fn upgrade_to_v7_preserves_conversations_children_and_allows_max_thinking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v6.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 6) {
                if let Some(apply) = migration.apply {
                    apply(&conn).unwrap();
                } else {
                    conn.execute_batch(migration.sql).unwrap();
                }
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-old', 'D:/old', '旧工作区', 1, 0, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, thinking, permission, computer_use, origin_kind, pinned,
                     archived, status, created_at, updated_at, unread)
                 VALUES ('conv-old', 'ws-old', '旧对话', 'high', 'full_access', 0, 'main', 0, 0, 'idle', 1, 2, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tasks (id, conversation_id, title, created_at, updated_at)
                 VALUES ('task-old', 'conv-old', '旧任务', 1, 2)",
                [],
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        assert_eq!(store.get_conversation("conv-old").unwrap().thinking.as_deref(), Some("high"));
        assert!(store.foreign_keys_enabled().unwrap());
        drop(store);

        let conn = rusqlite::Connection::open(&path).unwrap();
        let tasks: i64 = conn
            .query_row("SELECT count(*) FROM tasks WHERE conversation_id = 'conv-old'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tasks, 1, "重建 conversations 时不应级联删除子表");
        conn.execute("UPDATE conversations SET thinking = 'max' WHERE id = 'conv-old'", []).unwrap();
        let thinking: String = conn
            .query_row("SELECT thinking FROM conversations WHERE id = 'conv-old'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(thinking, "max");
        let violations: i64 =
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get(0)).unwrap();
        assert_eq!(violations, 0);
    }

    #[test]
    fn upgrade_to_v8_creates_timeline_tables_and_migrates_legacy_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v7.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 7) {
                if migration.foreign_keys_off {
                    conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
                }
                if let Some(apply) = migration.apply {
                    apply(&conn).unwrap();
                } else {
                    conn.execute_batch(migration.sql).unwrap();
                }
                if migration.foreign_keys_off {
                    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
                }
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-old', 'D:/old', '旧工作区', 1, 0, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, thinking, permission, computer_use, origin_kind, pinned,
                     archived, status, created_at, updated_at, unread)
                 VALUES ('conv-old', 'ws-old', '旧对话', 'high', 'full_access', 0, 'main', 0, 0, 'idle', 1, 2, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, permission, computer_use, origin_kind, pinned,
                     archived, status, created_at, updated_at, unread)
                 VALUES ('conv-empty', 'ws-old', '空对话', 'full_access', 0, 'main', 0, 0, 'idle', 1, 2, 0)",
                [],
            )
            .unwrap();
            conn.execute_batch(
                "INSERT INTO tasks (id, conversation_id, parent_id, title, status, done, total, note, details, created_at, updated_at)
                 VALUES ('legacy-parent', 'conv-old', NULL, '旧阶段', 'in_progress', 0, 0, '阶段备注', '', 10, 20);
                 INSERT INTO tasks (id, conversation_id, parent_id, title, status, done, total, note, details, created_at, updated_at)
                 VALUES ('legacy-done', 'conv-old', 'legacy-parent', '已完成项', 'done', 2, 5, '完成', '证据', 11, 30);
                 INSERT INTO tasks (id, conversation_id, parent_id, title, status, done, total, note, details, created_at, updated_at)
                 VALUES ('legacy-blocked', 'conv-old', 'legacy-parent', '阻塞项', 'blocked', 1, 4, '等依赖', '', 12, 25);",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        let trees = store.list_timeline_trees("conv-old").unwrap();
        assert_eq!(trees.len(), 1);
        assert_eq!(trees[0].title, "历史任务");
        assert_eq!(trees[0].tasks.len(), 3);
        assert_eq!(store.active_timeline_tree_id("conv-old").unwrap().as_deref(), Some(trees[0].id.as_str()));
        assert_eq!(store.list_timeline_trees("conv-empty").unwrap().len(), 0);
        assert_eq!(store.active_timeline_tree_id("conv-empty").unwrap(), None);
        let blocked = trees[0].tasks.iter().find(|task| task.id == "legacy-blocked").unwrap();
        assert_eq!(blocked.status, "blocked");
        assert_eq!((blocked.done_completed, blocked.done_total), (1, 4));
        let done = trees[0].tasks.iter().find(|task| task.id == "legacy-done").unwrap();
        assert_eq!(done.status, "done");
        assert_eq!((done.done_completed, done.done_total), (5, 5));
        let parent = trees[0].tasks.iter().find(|task| task.id == "legacy-parent").unwrap();
        assert_eq!(parent.status, "active");
        assert_eq!((parent.done_completed, parent.done_total), (0, 1));
        assert_eq!(parent.note, "阶段备注");
        assert_eq!(done.details, "证据");
        assert_eq!(done.parent_id.as_deref(), Some("legacy-parent"));
        // 旧表仍只读保留。
        let conn = rusqlite::Connection::open(&path).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM tasks WHERE conversation_id='conv-old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
        let violations: i64 =
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0)).unwrap();
        assert_eq!(violations, 0);
    }

    #[test]
    fn upgrade_from_legacy_v8_task_timeline_adds_subagents_without_duplicate_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-v8-timeline.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 7) {
                if migration.foreign_keys_off {
                    conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
                }
                if let Some(apply) = migration.apply {
                    apply(&conn).unwrap();
                } else {
                    conn.execute_batch(migration.sql).unwrap();
                }
                if migration.foreign_keys_off {
                    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
                }
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, 0],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO workspaces (id, path, display_name, trusted, pinned, last_opened_at)
                 VALUES ('ws-legacy', 'D:/legacy', '过渡工作区', 1, 0, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations
                    (id, workspace_id, title, permission, computer_use, origin_kind, pinned,
                     archived, status, created_at, updated_at, unread)
                 VALUES ('conv-legacy', 'ws-legacy', '过渡对话', 'full_access', 0, 'main', 0, 0, 'idle', 1, 2, 0)",
                [],
            )
            .unwrap();
            // 模拟工单 04 分支独立的 v8 task_timeline：已有列与四张表，但没有 subagents 表。
            conn.execute_batch("ALTER TABLE conversations ADD COLUMN active_timeline_tree_id TEXT;").unwrap();
            conn.execute_batch(TASK_TIMELINE_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO timeline_trees (id, conversation_id, title, description, created_at, updated_at)
                 VALUES ('tree-keep', 'conv-legacy', '保留树', '', 1, 2)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO timeline_tasks (tree_id, id, title, status, created_at, updated_at)
                 VALUES ('tree-keep', 'task-keep', '保留任务', 'active', 1, 2)",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE conversations SET active_timeline_tree_id = 'tree-keep' WHERE id = 'conv-legacy'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tasks (id, conversation_id, title, created_at, updated_at)
                 VALUES ('legacy-old-task', 'conv-legacy', '旧任务板遗留', 1, 2)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (8, 'task_timeline', 0)",
                [],
            )
            .unwrap();
        }

        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        assert_eq!(store.get_conversation("conv-legacy").unwrap().title, "过渡对话");
        assert_eq!(store.active_timeline_tree_id("conv-legacy").unwrap().as_deref(), Some("tree-keep"));
        let trees = store.list_timeline_trees("conv-legacy").unwrap();
        assert_eq!(trees.len(), 1, "过渡 v8 升级不得重复生成历史树");
        assert_eq!(trees[0].id, "tree-keep");
        assert_eq!(trees[0].tasks.len(), 1);
        assert_eq!(trees[0].tasks[0].title, "保留任务");
        assert!(
            store.list_subagents_by_root("conv-legacy").unwrap().is_empty(),
            "过渡 v8 缺少的 subagents 表必须在升级时补齐"
        );
        let migrations = store.list_schema_migrations().unwrap();
        assert_eq!(migrations.len(), 10);
        assert_eq!((migrations[7].version, migrations[7].name.as_str()), (8, "subagents"));
        assert_eq!((migrations[8].version, migrations[8].name.as_str()), (9, "task_timeline"));
        assert_eq!((migrations[9].version, migrations[9].name.as_str()), (10, "mcp_tool_permissions"));
        let conn = rusqlite::Connection::open(&path).unwrap();
        let legacy_tasks: i64 = conn
            .query_row("SELECT COUNT(*) FROM tasks WHERE id = 'legacy-old-task'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(legacy_tasks, 1);
        let tree_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM timeline_trees WHERE conversation_id = 'conv-legacy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tree_count, 1);
        let violations: i64 =
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| row.get(0)).unwrap();
        assert_eq!(violations, 0);
    }
}
