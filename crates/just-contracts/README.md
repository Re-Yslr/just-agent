# just-contracts

Just Agent Phase 1 的共享领域类型与接口真源（工单 JA-01）。本 crate 只定义 serde 可序列化的数据、少量纯显示辅助和两个空白边界 trait；不访问文件系统、网络或数据库，不实现任何业务。

## 变更管制

**本 crate 的公共类型（含字段、变体、默认值、serde 表示）只有 JA-01 可以修改，且任何增删改都必须先经协调者（lead）批准。** 其他工单只读：不得改本 crate，也不得在自己的 crate 复制一份共享 DTO 绕过。发现缺字段或矛盾时，停下来把“文件 + 缺失接口 + 建议”报给 lead。

依赖方向只能是上层读本 crate；本 crate 不依赖任何 Just crate。

## 导出清单

- 标识与时间：`Id`（`String` 别名）、`Timestamp`（UTC 毫秒，`i64`）、`ServiceResult<T>`。
- 工作区：`Workspace { id, path, display_name, trusted, pinned, last_opened_at }`。
- 对话：`ConversationMeta`、`ConversationOrigin::{Main, Side{origin_conversation_id, after_entry_id}, Subagent}`、`ConversationStatus::{Idle, Starting, Running, WaitingApproval, Stopping, Error, Suspended}`。
- 能力：`CapabilityKind::{Skill, Mcp}`、`Capability`、`Scope::{Global, Workspace(Id)}`、`Override::{Inherit, On, Off}`、`Group`、`GroupMember`、`EffectiveDecision`、`EffectiveSource::{WorkspaceExplicit, WorkspaceGroup(Id), GlobalExplicit, GlobalGroup(Id), Default}`。
- 提示词：`PromptMode::{Append, Replace}`、`PromptPreset`、`PI_DEFAULT_PROMPT_PRESET_ID`、`PromptPreset::pi_default()`。
- 模型：`CredentialRef::{Environment, WindowsCredentialManager}`、`ProviderApi`（`openai-completions` / `openai-responses` / `anthropic-messages`）、`ProviderProfile`、`ModelSpec`、`InputModality`、`ThinkingLevel::{Off, Minimal, Low, Medium, High, XHigh}`。
- 权限：`PermissionPreset::{ReadOnly, WorkspaceWrite, FullAccess}`、`ApprovalDecision`、`ApprovalStatus`。
- 任务：`Task`、`TaskStatus::{Pending, InProgress, Blocked, Done}`。
- 设置：`AppSetting`。
- 错误：`ServiceError::{InvalidInput, NotFound, Conflict, Unavailable, Timeout, PermissionDenied, Internal}`（都带 `message`）。
- 边界 trait：`Clock`、`IdGenerator` 只是可注入的空白接口，**没有任何实现**，不代表服务层已经存在。

## 不变量（实现方必须遵守）

1. **Id 是不透明 UTF-8 字符串**。调用方不得解析其内容，也不得假设某种格式；空串不是合法 Id。
2. **时间戳一律为 UTC 毫秒**（Unix epoch 起的 `i64`）。
3. **`PermissionPreset::default()` 必须是 `FullAccess`**（完全权限、默认不询问，这是产品决定）。`ReadOnly` 禁止文件写入；`WorkspaceWrite` 只允许写当前工作区并要求询问；`FullAccess` 映射到 pi 的 `danger-full-access` 且默认 `never`。降低权限不得继承更高授权。`PermissionPreset::pi_permission()` 给出映射，`asks_by_default()` 给出默认审批。
4. **电脑操作默认关**：`ConversationMeta::default().computer_use == false`。没有显式会话开关时不得启用。
5. **`Capability` 没有 `enabled` 字段**。单品的显式状态只能由 `Scope` + `Override` 或组表达；没有任何显式设置也没有组时，`EffectiveDecision { enabled: false, source: Default }`。默认关。
6. **`Override::Inherit` 表示该层没有决定，不等同于 `Off`**。`Off` 显式关闭能压过更低层的组启用；优先级固定（唯一版本）：
   - ① 工作区对该能力的直接 override → `WorkspaceExplicit`；
   - ② 该工作区任一已启用组包含该能力 → `WorkspaceGroup(id)`；
   - ③ 全局直接 override → `GlobalExplicit`；
   - ④ 任一全局已启用组包含该能力 → `GlobalGroup(id)`；
   - ⑤ 否则 `Default`。
   组只贡献 true（“加入”的 OR）；某组关闭不能抹掉另一层的直接启用。`Scope::Workspace(id)` 只对 id 相同的那个工作区生效，别的工作区数据绝不生效。来源显示用 `EffectiveSource::label_zh()`。
7. **`EffectiveDecision` 必须同时带 `enabled` 与 `source`**，不得只给布尔值。胜负来源以算法得到的第一个命中为准。
8. **`PromptPreset.mode`**：`Append`（推荐）只在 Just 默认系统提示词末尾追加，绝不改默认提示词构造；`Replace` 是高级模式且 UI 必须警告。内置 `PromptPreset::pi_default()`（稳定 ID 固定 `pi-default`，显示名 `Just 默认`、说明“使用 Just 自带的系统提示词，不做覆写。”）永远无覆写：`is_builtin == true` 的预设不可编辑、不可删除。
9. **`CredentialRef` 只保存引用名**（环境变量名或 Windows 凭据管理器条目名），绝不保存凭据明文；`Debug`/日志/错误里都不得输出凭据本身。`ProviderProfile.api_key_ref` 是 `Option<CredentialRef>`。
10. **`ModelSpec.context_window`、`max_output_tokens` 是容量上限**（正向整数）；`reasoning_levels` 是该模型允许的 `ThinkingLevel` 子集，`input` 是支持的输入模态。`ModelSpec.id` 是本地 id，`model_id` 是给上游的模型名，`ProviderProfile.default_model` 指向 `ModelSpec.id`。
11. **对话状态主线**：`Idle → Starting → Running → (WaitingApproval → Running) → Stopping → Idle`；异常 `Error`；挂起/恢复 `Suspended → Starting`。`ConversationOrigin::Side` 的 `origin_conversation_id` 必须指向存在的对话；`after_entry_id=None` 表示从末尾开始。
12. **`Task` 的 `done <= total`**；`parent_id` 不得成环；`TaskStatus` 与计数语义一致（Done 时 `done == total`）。`TimelineEntry` 归 just-workbench，不在这里。
13. **`ServiceError` 是结构化的**：serde 用 `code` 字段区分变体，带 `message`；`code()` 稳定，`Display` 为 `code: message`。调用方不得根据 `message` 文案分支逻辑。

## 序列化口径

- 字段名一律 snake_case；枚举变体用 snake_case（例外：`ProviderApi` 的 serde 名称是 kebab-case 的 `openai-completions` 等，`as_str()` 同）。
- `ConversationOrigin` 用内部标记 `type`（`main` / `side` / `subagent`）；`Scope` 用 `scope` + `workspace_id`；`EffectiveSource` 用 `kind` + `group_id`；`ServiceError` 用 `code`。
- 多数类型实现了 `Default` 且 `#[serde(default)]`，方便向前兼容；但 `Default` 不是业务默认值的替代品：安全默认（权限 FullAccess、电脑操作 false、能力默认关）见上。
- 本 crate 不依赖 `serde_json`（仅 dev 测试）；运行时序列化由调用方选择。

## 新增共享类型的流程

1. 先在 just-contracts 的 issue 里写明具体缺口与建议（不要越界改）。2. 只有 lead 批准并由 JA-01 修改后，其他 crate 才能按实际合并的 API 使用。3. 本 README 随公共类型一起更新。
