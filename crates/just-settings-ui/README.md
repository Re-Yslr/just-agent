# just-settings-ui（中文设置中心，JA-11 / JA-29）

可嵌入的 GPUI 整窗设置页：左侧 14 分类导航（可滚动、选中项自动可见）、顶部全设置搜索、右侧 max-width 行式分组表单，中文优先。只依赖 `just-contracts`、`just-settings`、`just-ui` 的公开 API；不访问网络、不保存凭据明文、不使用全局单例；偏好类型提供 `serde` 派生由宿主回调持久化。

> JA-29 的完整公共 API、JA-31 接线映射、测试数字与未测项见 [docs/acceptance/29-settings.md](docs/acceptance/29-settings.md)。本文档是概览。
>
> **JA-32 更新**：`SettingsSection::ALL` 仍为 14 项，但顺序/标签为 常规 / 外观 / 配置 / 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / **钩子与扩展** / 关于（`McpServers` 保留隐藏兼容变体）；`ConfigSubpage::ALL` 扩为 6 项（模型与提供商 / 默认模型 / Agent 预设 / 权限 / 工作流默认项 / **子代理**）；环境页为真实 pwsh7/Node/pi/Just 工具链检测与 pwsh7 路径设置，技能与插件页嵌入真实 `CatalogView`，新增钩子与扩展真实视图；`BUILTIN_SLOTS` 为 6 项；`settings_page` 合并四路测试，`layout_probe` 实测 80 anchors / 209 lines（960×600）。下文 JA-29 表格中“环境为空态、技能与插件为插槽空态、五个 slot、52+4 搜索项”等为历史记录，以本段与 [JA-32 验收](docs/acceptance/32-extension-platform.md) 为准。

## 页面与功能（JA-29）

| 分类 | 内容 |
| --- | --- |
| 常规 | 语言（简体中文固定）、启动行为、信息密度、默认发送行为（引导/排队，默认引导）、默认 Agent 预设摘要与入口、默认权限说明与跳转 |
| 外观 | 浅色/深色/跟随系统、字号档位、减少动态效果、时间线默认展开/收起 |
| 配置 | 标签子页：**模型与提供商**（默认）、**默认模型**、**Agent 预设**（原「提示词」，系统提示词预设）、**权限**、**工作流默认项**、**子代理**（JA-32 03：启用/默认模型/默认思考强度/最大嵌套深度/最大并发）；原页面功能/确认模态/测试全部保留 |
| 个性化 | 个性签名（单行短签 ≤80 字，保存回调）、Enter 换行/Shift+Enter 发送、智能列表续写、输入框全屏/拖高、提示词润色（简洁）、丝滑流式、Codex 推理滑条、模型分组收藏（默认全部开启） |
| MCP 服务器 | 宿主通过 `slots::MCP_SERVERS` 或 `with_section(SettingsSection::McpServers)` 提供真实视图；未接入时诚实空态 |
| Git 集成 | 诚实空态（尚未接入 Just Agent），列出未来能力范围，无假开关 |
| 环境 | JA-32 起真实显示 PowerShell 7（路径/版本/来源/状态/覆盖路径）、Node、pi、Just 版本与当前模型命令工具状态；支持保存/恢复 pwsh7 路径并校验主版本 7；其余未实装项保持诚实说明 |
| 工作树 | 诚实空态，无假开关 |
| 浏览器使用 | 诚实空态，无假开关 |
| 电脑操控 | 通过 `slots::COMPUTER_USE` 挂载 just-computer-ui 真实视图；未注册时诚实空态 |
| 已归档对话 | 渲染宿主传入的 `ArchivedConversationItem` 列表；打开/取消归档/删除（删除二次确认）均经回调；空态“暂无已归档对话”；不读数据库 |
| 通知 | 四事件（完成/出错/权限审批/追问与等待）各自启用开关 + 内置音效（Alert/Bell/Chime/Fault）+ 试听回调；音量 0–100（步进 10）；系统通知、任务栏未读角标、任务栏闪烁、提醒时机（始终/仅后台或最小化/仅其他应用） |
| 技能与插件 | JA-32 起由 `CatalogView`（“技能｜连接器”分段）真实目录视图填充；`SKILL_MCP`/`PLUGINS` 等插槽保留注册能力，旧占位卡移除 |
| 钩子与扩展 | JA-32 新增：声明式 Hook 事件表/详情/信任/启停/解析问题与 TS 扩展来源/哈希/信任/启停/迁移提示；`/hooks` 打开同一视图；未接入宿主时显示诚实空态 |
| 关于 | 版本、许可证、构建信息、技术栈说明 |

固定视图 id 为 `just-settings-page`（`SETTINGS_VIEW_ID`）。`SettingsSection::ALL` 为 14 个新分类的固定顺序；旧变体 `ModelsProviders / PromptPresets / Permissions / WorkflowDefaults / Other` 保留为隐藏兼容变体（`set_active_section` 传入会归一化到 `Config` 子页或 `Extensions`）。

## 偏好默认值（用户已确认）

- `GeneralPreferences::default_send_mode = SendModeUi::Steer`（引导）；`Queue`（排队）可选。
- `AppearancePreferences::timeline_default_expanded = true`。
- `PersonalizationPreferences`：signature 为空；`enter_for_newline / smart_list_continuation / fullscreen_composer / prompt_polish / smooth_streaming / codex_reasoning_slider / model_group_favorites` 全部为 `true`（与 tweakeroo 已启用设置一致）。
- `NotificationUiPreferences`（严格对齐用户 DSH 设置）：四事件全部启用；完成 `Alert`、失败 `Fault`、权限审批 `Bell`、追问/等待 `Bell`；`volume = 100.0`；`system_notifications / taskbar_badge / flash_taskbar = true`；`timing = Always`（始终提醒，当前会话也提醒）。音量是 `f32`（仅 PartialEq），越界/NaN 经 `clamp_volume` 夹取到 0–100。
- `SettingsUiPreferences` 含 `String`/`f32`，因此是 `PartialEq` 而非 `Eq`；全部偏好 `Serialize/Deserialize` + `#[serde(default)]`，旧 JSON 缺字段回落默认值。

## 嵌入

```rust
use std::sync::Arc;

use just_settings::SettingsService;
use just_settings_ui::{
    ArchivedConversationItem, NotificationPreviewCallback, SettingsAboutInfo, SettingsPage, SettingsUiPreferences,
};
use just_ui::theme::ThemeMode;

let page = cx.new(|_| {
    SettingsPage::new(service.clone())
        .with_theme(ThemeMode::Dark)
        .with_system_theme(ThemeMode::Dark)
        .with_preferences(SettingsUiPreferences::default())
        .with_about(SettingsAboutInfo::default())
        .with_on_preferences_changed(Arc::new(|preferences| {
            // 宿主在此持久化（含 personalization / notifications / default_send_mode / timeline_default_expanded）
            let _ = preferences;
            Ok(())
        }))
        .with_on_preview_sound(Arc::new(|event, sound, volume| {
            // 宿主调用 just-desktop 播放内置音效（本 crate 不自行播放）
            let _ = (event, sound, volume);
        }))
        .with_on_signature_changed(Arc::new(|signature| {
            // 可选；注入后签名保存只走此回调（否则随偏好回调持久化）
            let _ = signature;
            Ok(())
        }))
        .with_archived_conversations(vec![ArchivedConversationItem::new("conv-1", "旧对话")])
        .with_on_archived_action(Arc::new(|action, item| {
            // 执行打开/取消归档/删除；删除已在页面内二次确认；成功后宿主刷新列表
            let _ = (action, item);
            Ok(())
        }))
        .with_on_section_changed(Arc::new(|section| {
            let _ = section;
        }))
        .with_on_close(Arc::new(|| {}))
});
```

模型/提供商/Agent 预设/权限/allowlist 的写入全部调用 `SettingsService`；偏好通过构造参数与回调由宿主持久化。外观模式改变后立即解析为实际 `ThemeMode`（`page.theme_mode()`），同步已创建输入框并重绘；选择“跟随系统”时宿主通过 `page.set_system_theme(system_theme, cx)` 推送系统主题。无偏好持久化回调时不会提示“已保存偏好设置”。

配置类直达：

```rust
page.set_active_section(SettingsSection::Config);
page.set_config_subpage(ConfigSubpage::AgentPresets);
// 或按搜索锚点直达并高亮（自动切子页）：
page.navigate_to_anchor(SettingsSection::Config, "prompts.defaults");
```

旧 dev 工具调用 `page.set_active_section(SettingsSection::ModelsProviders)` 等仍然编译并归一化到对应配置子页。

## 扩展插槽

`BUILTIN_SLOTS` 提供六个稳定定位点（JA-32 起新增 `hooks-extensions`）；`SettingsExtensionView` 包装任意 `Render` 视图实体：

| slot id | 默认分类 | 标题 |
| --- | --- | --- |
| `settings.slot.computer-use` | 电脑操控 | 电脑操控 |
| `settings.slot.mcp-servers` | 隐藏兼容分类 `McpServers`（入口在技能与插件→连接器） | 连接器服务器 |
| `settings.slot.skill-mcp` | 技能与插件 | 技能与连接器 |
| `settings.slot.plugins` | 技能与插件 | 插件（并入钩子与扩展治理） |
| `settings.slot.workflow-defaults` | 配置（工作流默认项子页） | 工作流默认项 |
| `settings.slot.hooks-extensions` | 钩子与扩展 | 钩子与扩展 |

```rust
use just_settings_ui::{SettingsExtensionView, slots, SettingsSection};

page.update(cx, |page, _cx| {
    page.register_extension(
        SettingsExtensionView::new(slots::COMPUTER_USE, "电脑操控", computer_use_view)
            .with_description("由 just-computer-ui 提供"),
    );
    // 通用 slot 绑定：把任意扩展视图放到指定分类（例如 MCP 服务器页）
    page.register_extension(
        SettingsExtensionView::new(slots::SKILL_MCP, "MCP 目录", mcp_view)
            .with_section(SettingsSection::McpServers),
    );
});
```

同一 slot id 重复注册会替换旧视图。非内置 slot 默认渲染在「技能与插件」页；`with_section` 可覆盖归类（`extension_effective_section(slot, bound)` 为对应纯函数）。未注册的内置 slot 渲染“等待宿主接入”诚实空态卡，不提供假开关。

## 搜索

`search_settings` 与 `group_search_results` 是纯函数；查询按空白分词做 AND 匹配，覆盖标题、关键词、说明与分类，结果按 `SettingsSection::ALL` 顺序分组（分类 > 设置项）。默认索引含 52 条内置项 + 4 条内置 slot 项，外加动态提供商/模型/Agent 预设/工作区/自定义扩展。`SettingsSearchItem` 新增 `config_subpage: Option<ConfigSubpage>`：配置类结果自动切到对应子页并高亮滚动直达（`navigate_to_anchor` 也按 `models.`/`prompts.`/`permissions.`/`workflow.`/`subagents.` 前缀推断子页）。全部内置项与动态项都有渲染锚点；布局探针逐一验证。

## 语义、安全与边界

- **凭据**：`ProviderDraft` 只有凭据类型与引用名，没有明文 API key 字段；`just-settings` 只保存 `CredentialRef`；校验错误不回显输入内容；测试状态仍是占位 badge，不发起网络请求、不读取真实密钥。提供商/模型校验保持 JA-11 行为不变。
- **Agent 预设**：`pi-default`（界面名称“Just 默认”）内置只读可复制；自定义支持 Append/Replace（Replace 显示覆盖警告）；优先级 会话显式 > 工作区默认 > 全局默认 > Just 默认；删除预设后服务清理引用。常规页显示当前默认预设并可跳到「配置 > Agent 预设」设置全局/工作区默认。
- **权限**：只读 / 工作区可写 / 完全访问来自 just-settings；切换只影响之后创建的会话；选择完全访问需 `ConfirmAction::SelectFullAccess` 确认；取消保持原值。工作区模型允许列表规则不变。
- **已归档对话**：只存宿主传入的 `Vec<ArchivedConversationItem>`，不访问数据库；删除必须先弹 `ConfirmAction::DeleteArchivedConversation` 确认，确认后才回调宿主；回调失败保留确认框并内联报错。
- **通知**：只提供偏好与回调；试听未注入回调时返回中文 `Unavailable` 错误并显示内联提示，不播放声音、不 panic。
- **个性化签名**：草稿与保存分离；保存时去换行、去首尾空白、按字符截断至 `SIGNATURE_MAX_CHARS`（80）。
- **诚实空态**：Git/环境/工作树/浏览器使用与未接入的 MCP/电脑操控/技能插件插槽只显示说明卡与能力范围，不渲染任何假开关或假按钮。
- **视觉**：设置页普通文本 ≥12px（`micro` 已替换为 `px(12.0)`，行描述下限 `.max(12.0)`）；图标沿用 just-ui Lucide；无渐变；无 raw 颜色；未修改 `just-ui`。
- **导航滚动**：左侧导航使用 `ScrollHandle::scroll_to_item` 在进入分类时把选中项滚动进视口（行 `flex_none` 防止被压缩）；探针对每个分类断言选中项位于 `nav-scroll` 视口内。

## 预览与验证

```powershell
cargo run --offline -p just-settings-ui --example settings_preview -- --theme dark --section config --size 960x600
```

`--theme` 取 `light`/`dark`；`--section` 取 `general|appearance|config|personalization|mcp|git|environment|worktrees|browser-use|computer-use|archived|notifications|extensions|about`（旧别名 `models|prompts|permissions|workflow|other` 仍兼容）；`--size` 默认 `960x600`。示例只使用内存数据库与演示数据，不发网络请求、不读写真实用户配置。

验证命令（worktree 根目录）：

```powershell
cargo fmt --all
cargo test --offline -p just-settings-ui
cargo clippy --offline --all-targets -p just-settings-ui -- -D warnings
```

当前数字（JA-29）：lib 单测 3 passed、`settings_page` 20 passed、`layout_probe` 1 passed，合计 24 passed / 0 failed / 1 ignored doctest；`layout_probe` 在真实 960×600 GPUI 窗口中记录 191 行、遍历 14 分类、62 个搜索锚点全部高亮可见，并叠加注入 `COMPUTER_USE` 真实 slot 扩展与绑定到 `McpServers` 的 `probe.mcp` 扩展。详见 [docs/acceptance/29-settings.md](docs/acceptance/29-settings.md)。

## 已知限制（JA-29）

- Git/环境/工作树/浏览器使用的真实后端能力尚未接入：统一显示诚实空态（环境页仅显示只读平台/架构/版本）。
- MCP 服务器与电脑操控依赖宿主通过扩展插槽注入真实视图；本 crate 不实现 MCP 连接、电脑操控逻辑或任何插件进程。
- 通知真实播放、系统通知点击聚焦/切会话、任务栏未读角标与闪烁由 app / just-desktop 接线；本票只提供偏好模型、试听回调与 UI。
- 归档列表与动作由宿主提供与执行；本 crate 不读数据库、不自行刷新列表。
- 未接线 just-app/just-chat-ui/just-desktop/just-ui/后端 crate（工单禁止）；左下角签名显示、输入区引导/排队快捷切换、时间线默认展开消费等由 JA-31 接线。
- 偏好 JSON 持久化由宿主负责；`Cargo.toml` 新增 `serde`（workspace 已有版本）与 dev 依赖 `serde_json`（workspace 已有版本）；按工单 `Cargo.lock` 不提交。
- 自动化验证为状态机单测 + 真实 GPUI 布局探针；不含像素截图基线、逐帧动效观测或人工视觉/IME 验收。
- 动效（JA-22）保持：分区/搜索/模态/Toast/选中淡入与 `reduce_motion` 行为未改动；`render_sections.rs` 新页面沿用相同 token 与 reveal 规则。

## 设计借鉴

- **DSH 本地设置包**：整窗左窄导航 + 顶搜索 + 右侧行式分组、显式确认高风险权限、凭据只写与脱敏；通知默认值按用户已确认的 DSH 四事件设置建模（完成 Alert / 失败 Fault / 审批与追问 Bell、始终提醒、任务栏角标+闪烁、音量 100%），未复制 DSH 代码或密钥。
- **Just Agent 既有实现**：模型/提供商/Agent 预设/权限/工作流默认页与 SettingsService 真实功能全部保留，仅归位到「配置」子页；扩展插槽沿用既有 `SettingsExtensionView` 并增加通用 `with_section` 绑定。
- **取舍**：不引入新外部 crate/版本、不引入网络、不写数据库；无底层能力的功能宁可显示诚实空态也不做假开关。
