# 05: 模型、提示词与权限服务

**工单 ID：** JA-05  
**Blocked by：** JA-01、JA-02（均已合并）  
**计划波次：** Wave 3  
**状态：** 等待前置合并（blocked）

## What to build（目标）

在 store 之上提供模型提供商配置、系统提示词预设与权限预设/审批的状态机服务，为真实会话与设置页提供单一事实源。

## 允许修改的文件、目录与接口边界

- crates/just-settings/**（新建，唯一所有者）

**接口边界：** 依赖 just-contracts 类型与实际合并后的 just-store API（先读 crates/just-store/README）。若 store 缺必要方法，不修改它；报告 lead。公开接口写 crate README。

## 禁止修改范围

不改 just-contracts/store/其他 crate、根文件、docs。不做 UI，不发真实网络请求，不把凭据写明显。不要提交 Cargo.lock。

## 前置依赖

JA-01、JA-02（均已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. 模型/提供商服务：CRUD ProviderProfile 与 ModelSpec（id/name、baseURL、api 类型至少 openai-completions、contextWindow、max output、input 类型、reasoning 档位能力）；API key 只保存 CredentialRef（环境变量名或 Windows 凭据管理器条目），禁止回显；验证 URL/必填字段；解析工作区可用模型（allowlist），设全局默认模型与 per-workspace 授权，不允许的模型返回可读错误。
2. 系统提示词：内置预设 “Pi 默认” 永远无覆写；自定义 PromptPreset 支持 Append（推荐）与 Replace（高级并警告）。解析顺序：会话显式预设 > 工作区默认 > 全局默认 > Pi 默认。渲染时绝不篡改 pi 的默认系统提示词构造；Append 只加在末尾，Replace 才替换。拼接/字数/空串校验；预设预览文本可读。
3. 权限：PermissionPreset 的映射（ReadOnly → 文件只读 + ask；WorkspaceWrite → 工作区可写 + ask；FullAccess → danger-full-access + never）和默认值 FullAccess（按用户决定）。纯函数 evaluate_tool_request(preset, tool, target) 返回 Allow/Ask/Deny；写文件出工作区在 WorkspaceWrite 为 Ask 或 Deny 按契约，只读必须拒写入。审批状态机：None → Pending → ApprovedOnce/ApprovedForSession/ApprovedAlways/Denied/Expired；输入有 id、不能重复回答、会话级审批可查；过期拒绝后重新询问。默认完全权限下普通工具不弹审批；切到受限后新请求进入状态机；已有授权不能自动升级。
4. 仅实现纯逻辑和存储交互，不触发实际工具；提供供 UI 读的中文标签/说明与错误。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-settings 全过；clippy -D warnings。
- [ ] 测试覆盖：模型 allowlist 与默认回退、API key 不在 debug 输出；提示词 4 层优先级与 Append/Replace；权限三预设映射、默认 FullAccess；审批一次性/本会话/始终/拒绝/过期。
- [ ] git diff --name-only main...HEAD 只在 crates/just-settings/。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-settings
    cargo clippy -p just-settings --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/05-provider-prompt-permission，路径 D:/Project/just tree/05-provider-prompt-permission。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-05)。建议：feat(settings): add provider models and prompt presets；feat(settings): add permission presets and approval state machine；test(settings): cover policies and precedence。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
