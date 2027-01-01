# just-catalog（JA-06）

Just Agent 的 Skill / MCP 目录、分组与作用域规则封装，以及会话 overlay 生成。只依赖 `just-contracts`、`just-store` 与离线可用的 `flate2` / `crc32fast` / `sha2`；不访问网络、不启动 MCP 进程、不写 `~/.pi` 或 DSH 配置。

## 模块与公共 API

- `skill::SkillCatalog`：扫描调用方给的应用技能库，以及受信任工作区的 `.agents/skills` / `.pi/skills`；解析 `SKILL.md` frontmatter（`name` / `description` / 可选 `version` / `license`）；`add_directory`、`add_markdown`、`add_zip`、`read_full_text`、`search`、`delete`。无效项只进入 `SkillDiscovery.diagnostics`，不影响其他技能；重名保留先发现者。`add_directory` / `add_markdown` / `add_zip` 在写入前按解析后的 name 同时检查库内 `<name>` 与 `<name>.md`（忽略大小写，覆盖 Windows 语义），冲突返回 `Conflict` 且不写任何文件；多技能 ZIP 任一冲突时整包原子回滚。项目技能永远只读，删除返回 `PermissionDenied`。ZIP 读取器只支持单卷未加密的 stored/deflate 条目，拒绝 ZIP64、符号链接、盘符与 `..` 路径穿越，并限制单条目/总大小。
- `mcp`：`McpServerDraft` + `McpTransport::{Stdio, Http}`（`command/args/env/cwd` 与 `url/headers/oauth/auth`）；`validate_server_name`；`McpServerDraft::validate` 校验缺失 command/url、未知 URL 协议/非法 URL、server 名规则、oauth 与 auth 互斥等；`summary_lines` / 各配置类型的 `Debug` 全部脱敏。敏感键（token/key/secret/password/auth/cookie/credential 等）只接受**纯**环境变量引用（`$VAR` 或 `${VAR}`），任何字面量混入（如 `literal-${VAR}`）都被拒绝；`Authorization` 额外允许固定 `Bearer ` 前缀加纯引用（`Bearer ${VAR}`），其余字面量一律拒绝。`oauth.callbackUrl` 仅要求 loopback http、无 query/fragment，路径不限（`cimd` 时必须是 localhost/127.0.0.1 的 `/callback`，且不能组合 clientId/clientName）。`Connector` 是唯一执行连接的接口，`StubConnector` 用于离线测试并可预置工具/失败；`resolve_mcp_server` 只在内存里解析环境变量引用交给连接器。
- `Catalog`：把 Skill 与 MCP capability、分组、成员关系（`replace_group_members` 批量提交）、分组启停（`set_group_enabled`）与 scope override 全部写入 `just_store::SqliteStore`。MCP 配置保存在 `app_settings`（键前缀 `catalog.mcp.<capability id>`），只保存环境变量引用。Skill 有效项在发现时同步为 `Capability`（kind=Skill）；工作区来源的 Skill/MCP 用 `<name>@<workspace id>` 作为 store capability 键，展示名仍是 frontmatter 的 `name` / MCP 服务器名，避免不同工作区同名项在 `(kind,name)` 唯一约束下互相覆盖。
- 生效判定：`Catalog::resolve_effective` / `effective_resolution` 直接调用 `just-store::SqliteStore::evaluate_override`（底层是 store 纯函数 `resolve_effective`），不复制规则；`EffectiveResolution.source_label_zh` 给出“工作区显式开启”“工作区显式关闭”“工作区组 前端”“全局显式开启”“全局组 前端”“默认关闭”等中文来源，`explanation_zh` 给出原因。`Catalog::set_capability_enabled` 的 `Some(true/false)` 写显式 On/Off，`None` 清除覆盖（继承）。
- `Catalog::snapshot(workspace_id)`：只包含当前上下文（全局 + 该工作区）的 Skill / MCP / 分组；其他工作区的项目技能、MCP、分组不会出现。`Catalog::materialize_overlay_at(workspace_id, conversation_id, root)` 或生产路径 `materialize_overlay(workspace_id, conversation_id)` 生成 overlay 并返回 `OverlayManifest`。

## Overlay 生成物

在调用方指定目录（生产：`%LOCALAPPDATA%/Just/overlays/<派生目录名>`）。对话 id 是不透明 UTF-8，不限制字符集/空格/长度；`overlay_dir_name` 从 id 稳定派生 `conv-<slug>-<sha256 hex>`（安全、定长上限 94、不同 id 不碰撞），`OverlayManifest.conversation_id` 保留原始 id，`directory_name` 给出派生名：

- `settings.json`：`{"skills": ["<绝对路径>", ...]}`，仅最终启用的 Skill（指向源 `SKILL.md` 或独立 Markdown 的只读指针；并不会复制或修改源技能）。
- `mcp.json`：`{"$schema": "https://pi.dev/schemas/mcp.schema.json", "mcpServers": {...}}`，仅最终启用的 MCP；`env`/`headers`/`oauth.clientSecret` 里的 `${ENV}` 引用保持未解析。以 `normalized_server_name`（忽略大小写与 `-` / `_` 差异）为合并键：例如全局 `foo-bar` 与工作区 `foo_bar`、全局 `Docs` 与工作区 `docs` 同时启用时，mcp.json 只写工作区胜出项（键与展示名保留胜出项原名，如 `foo_bar` / `docs`），全局配置不重复出现。
- `enabled-skills.json`：已启用 Skill 指针清单（capability id、名称、绝对路径、作用域），供宿主/测试核对。
- `APPEND_SYSTEM.md`：非空时只列出已启用的 Skill/MCP 名称；空集合时生成 0 字节文件。

重建幂等（相同输入的文件字节完全一致），不使用时间戳。空集合生成合法空文件：`settings.json` 的 `skills: []`、`mcp.json` 的 `mcpServers: {}`、`enabled-skills.json` 的 `[]`、空 `APPEND_SYSTEM.md`。

## 使用示例

```rust,no_run
use just_catalog::{Catalog, McpServerDraft, Scope, StdioServerConfig, McpTransport};
use just_store::SqliteStore;

let store = SqliteStore::open("just-agent.sqlite")?;
let catalog = Catalog::new(store.clone(), "D:/Just/skills");
let ws = store.get_workspace("ws-1")?;
let snapshot = catalog.snapshot(Some(&ws.id))?;
let mcp = catalog.add_mcp_server(Some(&ws.id), McpServerDraft {
    name: "docs".into(),
    description: "文档检索".into(),
    transport: McpTransport::Stdio(StdioServerConfig {
        command: "npx".into(),
        args: vec!["-y".into(), "@acme/docs-mcp".into()],
        env: [("DOCS_TOKEN".to_string(), "${DOCS_TOKEN}".to_string())].into_iter().collect(),
        cwd: None,
    }),
})?;
let group = catalog.create_group("核心", "全局基础", Scope::Global)?;
catalog.replace_group_members(group.id(), &[mcp.id.clone()])?;
catalog.set_group_enabled(group.id(), true)?;
let manifest = catalog.materialize_overlay_at(Some(&ws.id), "conv-1", "D:/tmp/overlays/conv-1")?;
println!("{:?}", manifest.mcp_servers);
# Ok::<(), just_contracts::ServiceError>(())
```

## 技能与连接器页重做新增能力（store v10）

- **技能按目标作用域安装/迁移/删除撤销**：
  - `Catalog::install_skill_markdown / install_skill_directory / install_skill_zip(source, &Scope)`：安装到全局技能库或受信工作区的 `.agents/skills`；沿用目录复制上限、符号链接拒绝、ZIP 安全限制与整包原子性；未信任工作区返回 `PermissionDenied`。
  - `Catalog::migrate_skill(capability_id, &Scope, move_source) -> SkillEntry`：仅可写来源（应用技能库 / 受信工作区 `.agents/skills`、`.pi/skills`）可复制或移动；目标同名冲突返回 `Conflict` 且源不变；只读外部来源返回 `PermissionDenied`；同作用域返回 `InvalidInput`。
  - `Catalog::delete_skill_with_undo(capability_id) -> DeletedSkillUndo { token, name, capability_id }`：删除前把技能文件暂存到库内隐藏回收区 `.just-trash/<token>/`，并把 capability、组成员、scope 覆盖快照写入 `app_settings`（`catalog.skill_undo.<token>`）；`restore_deleted_skill(token)` 按原 capability id 还原文件、成员与覆盖；原位置已有同名技能/条目时返回 `Conflict`，不覆盖新内容。`delete_skill` 委托该实现并兼容旧调用。
  - `Catalog::skill_directory_for(&Scope)` 返回该作用域技能根；`SkillCatalog::add_*_to`、`delete_with_undo(entry, allowed_root)`、`restore_deleted(&DeletedSkill)` 为底层文件 API。
- **全量能力与分组**：`CatalogSnapshot` 新增 `all_items`（全部工作区/全局能力，供跨工作区组成员显示）、`all_groups`（全部作用域分组）、`show_plugin_skills`（持久化偏好，键 `catalog.ui.show_plugin_skills`，`Catalog::show_plugin_skills / set_show_plugin_skills`）。快照的 MCP 项聚合所有作用域（不再按工作区筛选）；`list_mcp_servers` / `search_mcp_servers` 仍保持旧的作用域过滤语义。运行时绑定与 overlay 仍只取当前工作区适用的 MCP（`scope_applies` 过滤）。
- **MCP 草稿测试**：`Catalog::test_mcp_draft(&McpServerDraft) -> McpConnectionStatus` 校验并连接，不写库、不更新已保存服务器状态；连接失败如实落在 `last_error`。
- **MCP 工具权限两层**（store migration v10，表 `mcp_tool_overrides`）：
  - `SqliteStore::set_mcp_tool_override(scope, capability_id, tool_name, Option<bool>)`（`None` 清除该层）、`get_mcp_tool_override`、`list_mcp_tool_overrides`、`effective_mcp_tool_enabled(cap, tool, ws)`；有效规则：工作区显式 > 全局显式 > 默认启用。
  - `Catalog::set_mcp_tool_enabled(cap, &Scope, tool, Option<bool>)`、`effective_mcp_tool_enabled`、`mcp_tool_permissions(cap, ws) -> Vec<ToolPermissionRecord>`（含 `global_override` / `workspace_override` / `effective_enabled`）；`CatalogItem.tool_permissions` 随快照给出当前上下文的权限记录。
  - `Catalog::runtime_mcp_tool_bindings(workspace_id) -> Vec<RuntimeMcpToolBinding { name, config, allowed_tools: Option<Vec<String>>, disabled_tools: Vec<String> }>`：被禁工具从 `allowed_tools` 中剔除；旧 `runtime_mcp_servers` 返回形状保持不变。

## 限制

- 测试不会调用生产 `materialize_overlay`（它写 `%LOCALAPPDATA%`）；生产路径函数只做路径计算测试。
- `!command` 形式的秘密命令替换不会被执行或保存为敏感值来源；OAuth client secret 与敏感 env/header 只接受纯环境变量引用（`Authorization` 的固定 `Bearer ` 前缀例外）；混入字面量会被校验拒绝。
- `StubConnector` 不访问网络；真实 MCP 连接由后续集成注入 `Connector` 实现。
