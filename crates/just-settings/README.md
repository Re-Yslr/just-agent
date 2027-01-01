# just-settings

Just Agent 的**模型提供商 / 模型允许列表 / 系统提示词预设 / 权限预设与审批状态机**服务（工单 JA-05）。
本 crate 只做纯逻辑与存储交互（经 `just-store`），不做 UI、不触发真实工具、不发网络请求。
公共类型来自 `just-contracts`，本 crate 不复制共享 DTO。

下游：`just-session`（JA-10，读默认与可用模型、权限/审批）、`just-settings-ui`（JA-11，设置页）、`just-app`（JA-12）。

## 快速开始

```rust
use just_contracts::{PermissionPreset, ProviderApi};
use just_settings::{
    ApprovalAnswer, ApprovalBroker, ModelInput, ProviderInput, RequestOutcome, SettingsService, ToolKind,
    ToolTarget,
};
use just_store::SqliteStore;

let store = SqliteStore::open("just-agent.sqlite")?;
let settings = SettingsService::new(store);

// 1. 提供商与模型（只接受 CredentialRef，不接收明文 API key）
let provider = settings.create_provider(
    ProviderInput::new("兼容服务", "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
        .with_api_key_ref(Some(just_contracts::CredentialRef::environment("OPENAI_API_KEY"))),
)?;
let model = settings.create_model(&provider.id, ModelInput::new("示例模型", "demo-model", 128_000, 16_000))?;
settings.set_global_default_model(Some(&model.id))?;
let resolved = settings.resolve_model(None, None)?; // 指定 → 全局默认 → 第一个可用模型
assert_eq!(resolved.model.id, model.id);

// 2. 系统提示词预设：Append 推荐；Replace 带警告
let preset = settings.create_prompt_preset(just_settings::PromptPresetInput::append("团队规则", "先读测试再改代码。"))?;
settings.set_global_default_prompt_preset(Some(&preset.id))?;
let resolved_prompt = settings.resolve_prompt_preset_for(None, None)?;
let rendered = just_settings::render_system_prompt("Just 默认系统提示词", &resolved_prompt)?;
assert!(rendered.text.starts_with("Just 默认系统提示词"));

// 3. 权限与审批：默认 FullAccess 不弹审批；受限后进入状态机
assert_eq!(settings.default_permission_preset()?, PermissionPreset::FullAccess);
let mut broker = ApprovalBroker::new("conv-1", PermissionPreset::default())?;
let target = ToolTarget::workspace_file("src/main.rs", "D:/work/proj");
assert!(matches!(broker.submit(ToolKind::Write, target.clone(), 0), RequestOutcome::Allowed { .. }));
broker.set_preset(PermissionPreset::WorkspaceWrite, 10);
let pending = broker.submit(ToolKind::Write, target, 20);
if let RequestOutcome::Pending { request_id, .. } = pending {
    broker.answer(&request_id, ApprovalAnswer::ApproveOnce, 30)?;
}
# Ok::<(), just_contracts::ServiceError>(())
```

`SettingsService` 可 `Clone`、线程安全；`Debug` 输出故意不含数据库路径或任何凭据引用。
`SettingsService::store()` 暴露底层 `SqliteStore`，用于对话/工作区等非设置操作。

## 模块与公开接口

根模块重导出以下全部公共项（也可按模块路径引用：`approval` / `labels` / `permission` / `prompt` / `provider` / `service`）。

### 1. 提供商与模型（`provider`）

输入类型（字段全部 `pub`，`new(...)` + `with_*` 构造）：

- `ProviderInput { name, base_url, api, api_key_ref: Option<CredentialRef>, enabled }`：`Debug` 不显示凭据引用名。
- `ModelInput { name, model_id, context_window, max_output_tokens, input, reasoning_levels, enabled }`。
- `validate_provider_input(&ProviderInput) -> ServiceResult<()>`、`validate_base_url(&str) -> ServiceResult<String>`、
  `validate_credential_ref(&CredentialRef) -> ServiceResult<()>`、`normalize_model_input(ModelInput) -> ServiceResult<ModelInput>`。

`SettingsService` 方法：

- 提供商：`create_provider(ProviderInput)`、`update_provider(id, ProviderInput)`、`get_provider(id)`、`list_providers()`、
  `delete_provider(id)`、`set_provider_default_model(provider_id, Option<&str>)`。
- 模型：`create_model(provider_id, ModelInput)`、`update_model(id, ModelInput)`、`get_model(id)`、`list_models()`、
  `list_models_by_provider(provider_id)`、`delete_model(id)`。
- 全局默认与 allowlist：
  - `global_default_model() -> ServiceResult<Option<Id>>` / `set_global_default_model(Option<&str>)`。
  - `global_model_allowlist() -> ServiceResult<Option<Vec<Id>>>` / `set_global_model_allowlist(Option<&[Id]>)`。
  - `workspace_model_allowlist(workspace_id)` / `set_workspace_model_allowlist(workspace_id, Option<&[Id]>)`。
- 解析：`available_models(Option<workspace_id>) -> ServiceResult<Vec<ModelSpec>>`、
  `resolve_model(Option<workspace_id>, Option<requested_model_id>) -> ServiceResult<ResolvedModel>`。
  `ResolvedModel { model, provider, source: ModelSource::{Requested, GlobalDefault, Fallback}, reason_zh }`。

校验规则：

- 名称 / `model_id` 必填、去除首尾空白、不含控制字符，有长度上限（常量 `MAX_*`）。
- `base_url` 必须 `http://` 或 `https://`（大小写不敏感），端口 1–65535 的数字；不允许空白/控制字符，
  不允许在 URL 中嵌入用户名或密码（请改用 `api_key_ref`）。主机名校验：
  - 方括号 IPv6 必须能解析为合法 `std::net::Ipv6Addr`（拒绝 `[::::]`、`[::1::2]`、`[gggg::1]` 等）；
  - 普通主机名按 ASCII LDH 标签校验：标签 1–63 字符（`MAX_HOST_LABEL_CHARS`）、总长 ≤253（`MAX_HOST_CHARS`），
    不允许空标签（`example..com`、前导点、尾随点）、下划线或原始非 ASCII 字符，标签首尾不得是连字符；
    国际化域名请使用 punycode（`xn--`）；
  - 全数字和点的 IPv4 形式必须能解析为合法点分十进制 IPv4 地址（拒绝 `999.999.999.999`、`1.2.3`）。
- 凭据引用只存储引用名：环境变量名须为 `[A-Za-z_][A-Za-z0-9_]*`；Windows 凭据管理器条目名非空、无控制字符、≤256 字符。
  **本 crate 没有任何接收明文 API key 的参数或字段**；`ProviderInput` 的 `Debug` 隐藏引用名，`SettingsService` 的 `Debug` 不输出任何状态。
- 模型：`context_window > 0`、`max_output_tokens > 0` 且 `max_output_tokens <= context_window`；`input` 非空且必须包含 `Text`
  （按 `Text`、`Image` 去重）；`reasoning_levels` 可空，去重并按 `ThinkingLevel::ALL` 顺序规范化。
- `update_model` 保持模型 id 与所属提供商不变；`update_provider` 保留 `default_model`。

可用模型与默认回退（**固定语义**）：

- 模型“可用”= 模型 `enabled` 且其提供商 `enabled`。
- `global_model_allowlist == None`：不限制（全部可用模型）；`Some(ids)`：只允许列表内的模型。列表 id 必须存在，去重保序；
  `Some(&[])` 表示全局没有任何可用模型。
- `workspace_model_allowlist == None`：继承全局；`Some(ids)`：在该工作区进一步收窄（与全局取交集，不能突破全局列表）。
- `available_models(scope)`：满足上述条件且已启用的模型，固定按显示名（不区分大小写）再按本地 id 升序。
- `resolve_model(scope, Some(id))`：
  - 未知 id → `NotFound`；空 id → `InvalidInput`；
  - 模型停用、提供商停用、不在全局允许列表、未授权给当前工作区 → `PermissionDenied`，`message` 为可操作的中文说明；
  - 全部通过 → `ModelSource::Requested`。
- `resolve_model(scope, None)`：
  1. 若设置了全局默认模型且它在当前作用域可用 → `ModelSource::GlobalDefault`；
  2. 否则回退到当前作用域 `available_models` 的第一个 → `ModelSource::Fallback`，`reason_zh` 说明回退原因（含失效默认的 id）；
  3. 没有任何可用模型 → `NotFound`（中文说明）。
- 删除模型/提供商/提示词预设（经本服务）采用统一的“预检 → 幂等清理 → 删除实体”顺序：
  1. 删除前完整预读并校验本服务管理的**全部**设置（全局默认模型、全局/工作区 allowlist、全局/工作区提示词默认、
     默认权限，键名见下）；任何 JSON 损坏、`value_schema_version` 不匹配、空/带空白 ID 等都会在写入前返回
     可读中文 `InvalidInput`，此时实体与所有设置保持原样。
  2. 计算受影响设置键的完整新值并只写有变化的键（绝对赋值/移除，幂等）；清理先于实体删除，因此清理失败时
     实体尚未删除，重复调用会重新预检并继续完成清理。
  3. 最后调用 store 删除实体（store 内部单事务；级联模型、对话引用由 store 负责）。
  若被绕过本服务直接经 `store` 删除实体，getter 会忽略悬空 id，解析按回退处理。

持久化键（`app_settings`，`value_schema_version = 1`）：
`settings.models.global_default`、`settings.models.global_allowlist`、`settings.models.workspace_allowlist.<workspace_id>`。
读到的版本不匹配或 JSON 非法 → 可读 `InvalidInput`（不 panic）。

### 2. 系统提示词预设（`prompt`）

输入与类型：

- `PromptPresetInput { name, description, text, mode }`，`append(name, text)` / `replace(name, text)` / `with_description`。
- `PromptSource::{Conversation, WorkspaceDefault, GlobalDefault, PiDefault}`（`label_zh()` 中文来源）。
- `ResolvedPromptPreset { preset: PromptPreset, source, is_override }`。
- `RenderedSystemPrompt { text, preset_id, preset_name, mode, source, override_applied, pi_default_preserved, warning_zh, summary_zh }`。
- `PromptPresetPreview { preset_id, name, description, mode, mode_label_zh, warning_zh, text, char_count, overrides_pi_default, summary_zh }`。
- `prompt_mode_label_zh(PromptMode)`（`追加（推荐）` / `整体替换（高级）`）、`prompt_mode_warning_zh(PromptMode)`、常量 `REPLACE_MODE_WARNING_ZH`。
- 常量 `MAX_PRESET_NAME_CHARS = 80`、`MAX_PRESET_DESCRIPTION_CHARS = 500`、`MAX_PRESET_TEXT_CHARS = 20_000`、
  `MAX_SYSTEM_PROMPT_CHARS = 100_000`（均按 Unicode 字符数）。

`SettingsService` 方法：

- `create_prompt_preset(PromptPresetInput)`、`update_prompt_preset(id, PromptPresetInput)`、`delete_prompt_preset(id)`、
  `get_prompt_preset(id)`、`list_prompt_presets()`。
- `global_default_prompt_preset()` / `set_global_default_prompt_preset(Option<&str>)`。
- `workspace_default_prompt_preset(workspace_id)` / `set_workspace_default_prompt_preset(workspace_id, Option<&str>)`。
- `resolve_prompt_preset_for(Option<conversation_preset_id>, Option<workspace_id>)`、
  `resolve_prompt_preset_for_conversation(conversation_id)`、`preview_prompt_preset(id)`。

纯函数：

- `render_system_prompt(pi_default: &str, resolved: &ResolvedPromptPreset) -> ServiceResult<RenderedSystemPrompt>`。
- `preview_prompt_preset_value(&PromptPreset) -> PromptPresetPreview`。

> 内部兼容名：参数/字段/函数名 `pi_default`、`pi_default_preserved`、`overrides_pi_default`、`PromptSource::PiDefault`、
> `PromptPreset::pi_default()` 与稳定 ID `pi-default` 保留不变（已有数据库与调用方兼容）；所有用户可见显示名与文案统一使用 Just 品牌。

规则：

- **内置“Just 默认”**（稳定 id `pi-default`，由 store migration v2 种子、v4 更新显示名/说明）永远无覆写：`update_prompt_preset` / `delete_prompt_preset` 返回
  `PermissionDenied`（错误文案为“内置的“Just 默认”提示词预设不可修改/删除”）；`get/list/preview/resolve` 会把该 id 规范化为 `PromptPreset::pi_default()`（空正文，name `Just 默认`，description `使用 Just 自带的系统提示词，不做覆写。`）。
  v4 升级时若已有 NOCASE 等于“Just 默认”的自定义预设，store 会先按 id 确定性改名为“Just 默认（自定义 N）”（仅改 name，保留正文/说明/时间戳/引用）再更新内置行，详见 just-store README。
- 自定义预设 `text` 不能为空/纯空白，不能含 NUL，≤20 000 字；名称必填 ≤80 字不含控制字符；说明 ≤500 字。首尾空白会被去除。
- 名称唯一由存储层报告 `Conflict`（含与内置重名）。
- **解析顺序固定**：会话显式预设 > 工作区默认 > 全局默认 > Just 默认。
  - 会话显式/工作区默认/全局默认若指向不存在的预设（悬空）会被跳过并继续向下一层回退；
  - 显式选择 `pi-default` 或任何内置预设，命中对应层级但 `is_override == false`；
  - 删除自定义预设时 store 清空对话引用，本服务在删除前先按“预检 → 幂等清理 → 删除”顺序清空引用它的
    全局/工作区默认设置（详见第 1 节的删除原子性说明）；
  - 工作区 id 查询参数可带首尾空白：服务会用 store 返回的规范化 `workspace.id` 拼设置键（读取/设置/解析一致）；
    工作区不存在返回 `NotFound`；会话 id 不存在返回 `NotFound`。
- **渲染**（`render_system_prompt`）：
  - 无覆写（Just 默认）：`text == pi_default` 逐字不变；`override_applied = false`、`pi_default_preserved = true`、`warning_zh = None`；摘要为“未覆写 Just 默认系统提示词（来源：…）”。
  - `Append`：若 `pi_default` 非空，`text = pi_default + "\n\n" + preset.text`（`pi_default` 作为原样前缀保留，不在其中插入/裁剪任何字符）；
    若 `pi_default` 为空，`text = preset.text`。`warning_zh = None`。
  - `Replace`：`text = preset.text`（不包含 `pi_default`），`pi_default_preserved = false`，`warning_zh = Some(REPLACE_MODE_WARNING_ZH)`。
  - 渲染时再次校验正文非空/≤20 000 字，并校验最终文本 ≤100 000 字（**无覆写的 Just 默认路径同样校验 `pi_default` 长度**）；
    超限或存储被绕过写入坏数据时返回可读 `InvalidInput`（含 Just 默认文案）。
  - 本函数只操作调用方传入的字符串，不读取/构造/修改默认提示词的来源。
- 预览：Just 默认为空正文无覆写预览（`mode_label_zh` 为“无覆写（Just 默认）”、无警告，摘要“Just 默认：不覆写，直接使用 Just 自带的系统提示词。”）；自定义预设包含正文字符数、模式中文标签、`Replace` 警告与中文摘要（追加/替换均使用“Just 默认系统提示词”文案）。
- `REPLACE_MODE_WARNING_ZH` = `高级模式：整体替换会覆盖 Just 默认的系统提示词；除非你明确知道 Just 默认提示词的内容，否则推荐使用“追加”。`

持久化键：`settings.prompts.global_default`、`settings.prompts.workspace_default.<workspace_id>`。

### 3. 权限预设、工具策略与路径边界（`permission`）

- 合同常量由 `just-contracts` 提供：`PermissionPreset::{ReadOnly, WorkspaceWrite, FullAccess}`，
  `label_zh()` / `description_zh()` / `pi_permission()`（`read-only` / `workspace-write` / `danger-full-access`）/ `asks_by_default()`
  （仅 `FullAccess` 为 `false`）。`PermissionPreset::default() == FullAccess`。
- `ToolKind::{Read, Write, Edit, Delete, Execute, Network, Other}`（`ALL`、`label_zh()`、`is_file_write()`、
  `from_tool_name(&str)` 常见名称最佳努力归类）。
- `ToolTarget::{File { path, workspace_root: Option<String> }, Other { description }}`，构造器
  `workspace_file(path, root)` / `outside_file(path)` / `other(description)`。
- `evaluate_tool_request(preset, tool, target) -> ApprovalDecision`（纯函数，不执行工具）。
- `explain_tool_request(preset, tool, target) -> ToolPolicyDecision { decision, reason_zh, inside_workspace: Option<bool> }`。
- `path_is_within_workspace(path, workspace_root) -> bool`（纯词法判定）。

策略表：

| 预设 | 读取 | 工作区内文件写入 | 工作区外/无法确认位置的文件写入 | 执行命令 / 网络 / 其他 |
|---|---|---|---|---|
| `ReadOnly` | Allow | **Deny** | **Deny** | Ask |
| `WorkspaceWrite` | Allow | Ask | **Deny** | Ask |
| `FullAccess` | Allow | Allow | Allow | Allow |

- 写入类工具 = `Write` / `Edit` / `Delete`；对 `ToolTarget::Other`（非文件目标）的写入在受限模式下为 `Deny`。
- `WorkspaceWrite` 的工作区外写入按契约选择 **Deny**（“仅允许写入当前工作区”）。旧授权永不能越过 `Deny` 或 `Allow`。
- 路径判定为词法级：`.` 忽略、`..` 回退、相对路径按工作区根解析；盘符/UNC 服务器与共享名/组件按 Windows 习惯不区分大小写；
  `\\?\` 扩展长度前缀可解析（含大小写不敏感的 `UNC\`）；空/纯空白路径、含 NUL、`C:foo` 驱动器相对路径一律视为工作区外。
- **无盘符的单前导 `/` 或 `\` 路径一律视为无法确定盘符 → 不在工作区内**：例如
  `path_is_within_workspace("\\work\\proj\\a.txt", "\\work\\proj")`、`path_is_within_workspace("/work/proj/a.txt", "/work/proj")`
  都为 `false`；工作区根自身是这种写法时同样返回 `false`。真实盘符绝对路径（`D:/`、`\\?\D:\`）、UNC 与相对路径语义不变。
- **除精确的 `.` 与 `..` 外，任何以点或空格结尾的组件（`.. `、`.. .`、`... `、`name.`、`name `）一律拒绝（返回 `false`）**：
  Win32 会去掉组件尾部的空格与点，按普通名字处理可能被归一为 `..` 或与工作区内名称合并而绕过前缀检查。
  中间含空格/点但末尾不是点或空格的正常名称（如 `my docs/a.txt`、`.env`、`a..b/c`）仍按工作区内处理。
  **不解析符号链接/重解析点**；防符号链接逃逸需要调用方在真实路径上另行校验。

`SettingsService` 权限默认值方法：

- `default_permission_preset() -> ServiceResult<PermissionPreset>`：未设置时返回 `FullAccess`（产品决定，默认不询问）。
- `set_default_permission_preset(preset) -> ServiceResult<PermissionPreset>`：用户动作，写入 `app_settings` 键 `settings.permissions.default`。
- `effective_permission_for_conversation(conversation_id)`：返回 `ConversationMeta::permission`（对话自身是生效权限的单一事实源；修改全局默认不会追溯改变已有对话）。

### 4. 审批状态机（`approval`）

`ApprovalBroker` 是**单个会话**的纯内存审批台账（可在测试里克隆），不访问数据库/文件系统。
审批请求状态：`None`（尚未提出）→ `Pending` → `ApprovedOnce` | `ApprovedForSession` | `ApprovedAlways` | `Denied` | `Expired`。

类型：

- `ApprovalAnswer::{ApproveOnce, ApproveForSession, ApproveAlways, Deny}`（`label_zh()`、`resulting_status()`）。
- `ApprovalRequest { id, session_id, tool, target, target_class, reason_zh, status, preset, preset_epoch, created_at, expires_at, resolved_at }`。
- `ApprovalGrant { request_id, session_id, tool, target_class, preset, kind: GrantKind::{Session, Always}, epoch, granted_at }`。
- `TargetClass::{InsideWorkspace, OutsideWorkspace, NonFile}`：授权匹配粒度（工具精确匹配、目标只按类别匹配，不比较具体路径文本）。
- `RequestOutcome`：
  - `Allowed { reason_zh }`：策略直接允许（FullAccess 或只读查询），不产生请求记录；
  - `Granted { request_id, status, reason_zh }`：沿用已有授权，产生一条状态为 `ApprovedForSession` / `ApprovedAlways` 的记录；
  - `Pending { request_id, expires_at, reason_zh }`：已创建 Pending 等待回答；
  - `Denied { reason_zh }`：策略直接拒绝，不产生请求记录。
  方法：`decision() -> ApprovalDecision`、`request_id() -> Option<&str>`、`reason_zh()`。

`ApprovalBroker` 方法：

- `new(session_id, preset) -> ServiceResult<Self>`：空/纯空白 session id 返回 `InvalidInput`（中文“审批会话 ID 不能为空”），
  带首尾空白同样拒绝；`with_default_ttl_ms(Option<u64>)` 是构建器；`session_id()`、`preset()`、`preset_epoch()`、`default_ttl_ms()`。
- `submit(tool, target, now_ms) -> RequestOutcome`：生成进程内唯一的请求 id。
- `submit_with_id(id, tool, target, now_ms) -> ServiceResult<RequestOutcome>`：调用方提供 id；空、首尾空白、重复（含已结束记录/自动放行记录）分别报 `InvalidInput` / `Conflict`。
- `answer(id, answer, now_ms) -> ServiceResult<ApprovalStatus>`。
- `expire_stale(now_ms) -> Vec<Id>`：把到期 Pending 标为 `Expired`。
- `requests()`、`get_request(id)`、`status(id)`、`pending_requests()`、`session_approvals()`、`grants()`、`active_grants()`。
- `set_preset(preset, now_ms) -> Vec<Id>`：权限预设变化时计数 `epoch + 1`；所有 Pending 立即转 `Denied` 并返回其 id；
  旧会话授权失效；`ApprovedAlways` 记录保留但只在其获批时的预设下重新生效。预设未变则什么也不做。

语义要点：

- **FullAccess 默认不弹审批**：`submit` 直接返回 `Allowed`，`requests()` 为空。切到受限预设后，策略为 `Ask` 的请求没有可用授权时进入 `Pending`。
- **一次性**：`ApproveOnce` → `ApprovedOnce`，不产生任何授权；同样的下一次请求重新 `Pending`。
- **本会话**：`ApproveForSession` → `ApprovedForSession` + `GrantKind::Session` 授权；只对**同会话、同权限预设、同 epoch、同工具、同目标类别**的新 `Ask` 请求自动放行（`Granted`）。
  权限预设任何变化都会使旧会话级授权失效（即使之后再切回原预设，也需重新审批）。`session_approvals()` 可查全部会话级批准记录。
- **始终**：`ApproveAlways` → `ApprovedAlways` + `GrantKind::Always` 授权；跨 epoch 保留，但只匹配**同会话、同权限预设、同工具、同目标类别**的 `Ask` 请求。
  它不能越过策略 `Deny`（例如只读写入始终拒绝）或改变 `Allow` 的判定。
- **拒绝**：`Deny` → `Denied`，不产生授权；新请求会重新询问。
- **过期即拒绝**：`expires_at` 由 `with_default_ttl_ms` 在新 Pending 创建时用 **checked 运算**计算：
  正常为 `now_ms + ttl`，`None` 表示不自动过期；若 TTL 超出 `i64` 或加法溢出，则 `expires_at = now_ms`
  （立即过期，fail-closed），绝不会静默变成“永不过期”。
  `now_ms >= expires_at` 时 `answer` 把记录标为 `Expired` 并返回 `ServiceError::Timeout`（中文提示重新发起请求）；新请求会重新进入 `Pending` 并得到新 id。
  `expire_stale` 可显式批量过期。
- **不能重复回答**：非 Pending 状态再次 `answer` 返回 `Conflict`（含已批准、已拒绝、已过期）。不存在的 id → `NotFound`。
- **已有授权不自动升级**：`ApprovedOnce` / `ApprovedForSession` / `ApprovedAlways` 的记录状态与授权种类一经写入不再变化；
  切换权限预设只会让旧的会话授权失效/拒绝未处理请求，不会把任何授权改成更宽的种类。
- 授权匹配忽略具体路径/命令文本，只按 `tool` + `target_class`；同一类别内的不同文件路径会沿用授权。
- `ApprovedAlways` 仅保存在当前 `ApprovalBroker` 实例中（不落盘、不跨进程重启）；需要跨重启持久化属于后续会话/集成层决定。

### 5. 中文标签（`labels`）

`provider_api_label_zh`、`input_modality_label_zh`、`credential_ref_kind_label_zh`（只说明引用类型，不输出引用名）、
`approval_decision_label_zh`、`approval_status_label_zh`；`ToolKind` / `PromptSource` / `ModelSource` / `ApprovalAnswer` / `GrantKind` /
`TargetClass` 自带 `label_zh()`。权限/思考档位标签来自 `just-contracts`。

## 持久化与错误约定

- 全部设置写入 `just-store` 的 `app_settings`（JSON 文本，`value_schema_version = 1`）；提供商/模型/提示词预设使用 store 对应表。
- 未修改 `just-store`；所需全局/工作区默认与 allowlist 均通过既有 `app_settings` API 保存。
- 删除原子性边界：`just-store` 未暴露同时覆盖实体表与 `app_settings` 的事务 API；本 crate 采用“完整预检 →
  幂等清理设置 → 删除实体（store 内部单事务）”。因此损坏/版本不符/校验失败时实体和设置完全不变；清理写入失败时
  实体尚未删除，重复调用会继续完成清理；若最终 store 删除失败，设置已清理但实体仍在，重复调用可重试删除——
  最坏情况是少引用，不会出现“实体已删而引用残留或只清一半”。清理写入失败路径由 `cfg(test)` 故障注入在 lib 单测覆盖。
- 错误码：不存在 `NotFound`；唯一约束冲突 `Conflict`；非法输入/校验失败/损坏设置 `InvalidInput`；策略或权限拒绝、内置预设修改 `PermissionDenied`；
  审批过期 `Timeout`。消息为可操作的中文；程序分支请使用 `ServiceError::code()`。
- 所有时间戳为 UTC 毫秒；审批方法显式接收 `now_ms` 便于确定性测试。

## 测试与验证

```powershell
cargo fmt --all -- --check
cargo test -p just-settings --offline
cargo clippy -p just-settings --all-targets --offline -- -D warnings
```

测试覆盖：

- `tests/provider_models.rs`：提供商/模型校验与 CRUD（含 IPv6/主机标签/空标签/连字符/总长等 URL 负例）、
  凭据只存引用且运行期真实 secret 不出现在 API/JSON/Debug/数据库文件、allowlist 交集与默认回退、显式请求的可读错误、
  删除清理、悬空引用与损坏设置容错。
- `tests/prompts.rs`：Just 默认不可改/无覆写、四层优先级、悬空回退、Append/Replace 渲染与警告、字数/空串/拼接校验、
  无覆写路径的 `MAX_SYSTEM_PROMPT_CHARS` 上限、带首尾空白 workspace id 的规范化键、预览、持久化；
  以及 `prompt_branding_copy_uses_just_default_everywhere` 文案回归（内置名称/说明、错误消息、模式标签、预览/渲染摘要、`REPLACE_MODE_WARNING_ZH` 全部为 Just 品牌且无旧品牌残留）。
- `tests/permissions_approval.rs`：三预设策略矩阵、路径边界（Windows/UNC/转义/无盘符单前导斜杠/尾部点与空格组件）、
  默认 FullAccess 与持久化、审批一次性/本会话/始终/拒绝/过期/重新询问、预设切换使旧授权失效且不自动升级、
  空 session id 拒绝、TTL 溢出 fail-closed、中文标签。
- `tests/delete_atomicity.rs`：对 delete_provider / delete_model / delete_prompt_preset 注入损坏 JSON、错误
  `value_schema_version`（含无关的默认权限设置）和空/带空白 ID，断言返回可读中文错误、实体仍在、设置行逐字节不变；
  以及部分清理/已清理未删除状态下的重复调用幂等收敛。
- lib 单测（`snapshot.rs`）：测试故障注入“清理第 2 次写入失败”时实体仍在、部分清理状态合法，重复调用完成剩余清理与删除。
- lib 文档示例（`no_run` 编译检查）。

## 非目标与边界

- 不做 UI 控件、不触发真实工具、不发起网络请求、不读取凭据值（只校验引用名格式）。
- 不修改 `just-contracts`、`just-store` 或其他 crate；不提交 `Cargo.lock`（由 lead 统一维护）。
- 路径判定是词法级；真实会话在执行工具前如需防符号链接逃逸应基于真实路径做额外校验。
