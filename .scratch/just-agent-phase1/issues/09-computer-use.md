# 09: 电脑操作入口、设置与原生驱动骨架

**工单 ID：** JA-09  
**Blocked by：** JA-01（已合并）  
**计划波次：** Wave 2  
**状态：** 等待前置合并（blocked）

## What to build（目标）

按已确认安全模型实现电脑操作的第一层闭环：默认关闭的权限状态与按应用授权、输入框下方的选择器视图、设置分区和只读 Windows 驱动骨架（枚举窗口/截图，不做系统输入）。

## 允许修改的文件、目录与接口边界

- crates/just-computer/**（新建，唯一所有者）
- crates/just-computer-ui/**（新建，唯一所有者）

**接口边界：** 只读 just-ui 基础组件做 View。不要把电脑操作与 DSH CUA 绑定。后续 JA-12 将其放到 composer 下和 settings。状态条/设置接口留给集成，但 API 文档化。

## 禁止修改范围

不改 just-contracts/ui/其他 crate、根文件、docs、.scratch；不要实际操控当前桌面做测试；不调用网络；不自动修改系统设置；不要提交 Cargo.lock。

## 前置依赖

JA-01（已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. crates/just-computer：ComputerUseState{enabled:false 默认, session_id, active_apps, grants}；AppGrant 以 app_id（稳健的 exe 路径或窗口身份）+ 用户决定（Ask 默认 / AllowOnce / AlwaysAllow / AlwaysDeny）存储；AlwaysAllow/Deny 只存在自己的 store（可在 crate 的 state 内存/接口实现，经调用者存）；查询剩余权限。状态机覆盖开/关会话、撤销再询问、会话结束清空临时授权，Always 持久选项保留。安全断言：没有 enabled 与 Allow 不可返回 allowed。
2. Windows 原生适配层：list_visible_top_level_windows -> WindowInfo{id,title,process_name,pid,rect}；capture_window_screenshot(window_id)-> 内存图像/PNG 文件（只读，必须用系统 API 而不是模拟输入）；窗口不存在/失效要返回可读 Error。不要实现 JS/Node。输入动作只留 trait 并返回 NotSupportedForNow，不在本票做真实键鼠。
3. crates/just-computer-ui：两个可嵌入 GPUI 视图：ComposerComputerUseChip（位于输入框下方一排，显示「电脑操作：关闭 / 仅本会话开启」、本会话用过的应用数；点击弹出含总开关、当前会话应用和授权入口的紧凑 popover）和 ComputerUseSettingsView（设置里的整页分区：总开关默认关；说明；已授权应用列表：始终允许/始终拒绝/再次询问；开关：实时预览、操作动画、允许请求使用系统鼠标和键盘，默认不启用系统输入）。中文文案，与 just-ui 风格一致。
4. 不真正写系统授权数据库；用 trait/回调交给 host。测试只测纯权限状态和枚举的容错/空窗口，不读取用户画面。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-computer -p just-computer-ui 全过；clippy -D warnings。
- [ ] 测试证明：默认 enabled=false；无授权为 Ask；AllowOnce 不跨会话；Always 可查询/撤销；默认不启用系统鼠标键盘；开关关闭后不要返回允许。
- [ ] 在 Windows 上 cargo test 可调 list_visible_top_level_windows（至少返回自身可见窗或空，不能 panic）；截图接口有可用路径但不要求手动截图验收。
- [ ] git diff --name-only main...HEAD 只在允许路径。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-computer -p just-computer-ui
    cargo clippy -p just-computer -p just-computer-ui --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/09-computer-use，路径 D:/Project/just tree/09-computer-use。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-09)。建议：feat(computer): add computer-use permission state；feat(computer): add read-only Windows window inspection；feat(computer-ui): add composer chip and settings view。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
