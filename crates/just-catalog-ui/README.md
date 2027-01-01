# just-catalog-ui

技能与 MCP 管理页（GPUI，参照 DSH 插件 `dsh-skill-mcp-panel` 的交互重做）。

## 页面结构

- **外壳**：顶部「技能 | MCP」页签（默认技能）；左栏（技能 320px / MCP 304px）+ 右侧单列工作区（最大 840 / 760px）；容器宽度 ≤ 1000px 时列表/右栏单栏切换，右栏顶部带「返回列表」。不再渲染旧版「发现技能 / 全局 / 项目」导航与显式三态层覆盖控件。
- **技能左栏**：工作区下拉（全局 + 各工作区 + 新建工作区，默认全局）→ 工具行 `[+ 添加] [批量] [分组] [筛选与操作]` → 搜索（名称/描述）→ 分组 chips（全部 n + 各组计数 + 未分组 n；0 置灰）→ 列表行（LED、名称、来源 tag、一行简介、行尾开关；只读来源禁用开关/删除/迁移）。
- **技能右栏（非弹窗）**：
  - 详情阅读器：标题 + 来源/作用域 pill + 开关；打开目录；可写来源的删除（toast 撤销）、移动/复制；简介/适用场景/分组标签 + 添加分组；SKILL.md 阅读视图 / Markdown 源码切换、复制、Frontmatter 折叠；阅读视图使用 `just-markdown`。
  - 添加：选择目标作用域（全局或受信工作区）+ 单文件 `.md` / 文件夹 / zip（路径提交或宿主选择器）。
  - 分组管理：新建（默认全局作用域）、卡片列出跨工作区/跨 Skill+MCP 成员、重命名、删除二次确认、查看、移出成员、从当前工作区勾选添加。
  - 迁移/复制：源/目标作用域多选、复制或移动、成功/失败明细（移动模式仅支持单一目标）。
- **批量模式**：行首 checkbox + 底部 Dock（已选 n、全选/取消、全部启用/停用、添加到分组…、迁移到…、取消）。
- **筛选与操作浮层**：显示插件/内置技能开关（持久化偏好）、来源筛选、全部启用/停用、打开目录。
- **MCP 左栏**：添加服务器、刷新、搜索（名称/传输/地址/命令/工具）、分组 chips（跨服务器全局分组）+ 分组管理入口、列表行（状态点、名称、传输/来源 tag、工具数、启停开关）。MCP 列表不按工作区筛选（聚合全局 + 所有工作区）。
- **MCP 右栏**：hero（名称 + 传输/来源 pill + 状态 + 开关 + 测试连接/重启）；子页签：
  - 配置：就地表单（名称/说明、STDIO 命令/逐项参数/工作目录/环境变量行；HTTP URL/请求头行/OAuth/认证）；敏感值只允许 `$VAR`/`${VAR}` 并脱敏，编辑留空保持旧值；dirty 提示、保存/还原、删除二次确认。
  - 工具权限：列出最近发现工具，全局/工作区两层开关（有效规则：工作区显式 > 全局显式 > 默认启用），可清除显式覆盖恢复默认；工作区层上下文可选。
  - 源配置：只读标准 `mcpServers` JSON（数据实际存于 Just SQLite，不伪造 YAML），可复制。
  - 新增向导：向导配置 + 粘贴标准 `mcpServers`/`servers`/单服务器/裸映射 JSON 解析填充；创建前可用当前草稿测试连接（不落库）。

## 集成

```rust,ignore
let view = CatalogView::new(snapshot)
    .with_theme(ThemeMode::Dark)
    .with_host(host)          // impl CatalogUiHost
    .with_reduce_motion(false)
    .with_embedded(false);
let entity = cx.new(|_| view);
```

`CatalogUiHost` 保留旧回调并新增带默认实现的方法：`set_capability_enabled_at`、`save_mcp_server_at`、`delete_skill_with_undo`、`restore_deleted_skill`、`install_skill_from_path`、`pick_and_install_skill`、`migrate_skills`、`test_mcp_draft`、`set_mcp_tool_enabled`、`mcp_tool_permissions`、`set_show_plugin_skills`、`open_directory`。旧宿主未覆盖新方法时回退到旧回调或返回“未接入”提示，不会伪装成功。

## 测试

- `tests/view_behavior.rs`：不再渲染旧全局/项目导航；工作区下拉只筛技能、MCP 聚合所有作用域；跨工作区分组 chips/计数/管理/重命名/二次确认删除；只读来源禁用开关/删除/迁移；添加 `.md` 到受信工作区与未信任拒绝；复制迁移与结果明细；删除撤销（恢复同一 capability id/文件/组成员/覆盖）与还原冲突如实报错；MCP 向导 JSON 解析（单台/多台/裸映射）、草稿测试不落库、密钥留空保留、明文拒绝且不泄露、工具权限两层生效与运行时绑定剔除、MCP 分组；960px 窄容器单栏切换与 MCP 两步删除；偏好持久化。
- `tests/keyboard_probe.rs`：960×600 真实窗口键盘/布局探针（页签、搜索输入、列表行进入详情、添加/分组右栏模式、MCP 列表与新增向导、Escape 返回）。
- 单元测试：JSON 解析、敏感行脱敏/留空保留、键盘输入缓冲。
