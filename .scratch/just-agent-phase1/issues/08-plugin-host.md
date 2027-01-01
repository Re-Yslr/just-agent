# 08: 进程外插件宿主与贡献协议

**工单 ID：** JA-08  
**Blocked by：** 无（可独立开工）  
**计划波次：** Wave 1  
**状态：** 可认领（ready-for-agent）

## What to build（目标）

搭出“DSH 式自由扩展”的界面插件轨道骨架：读取 plugin.json，启动进程外插件，经 JSONL 交换，暴露贡献点和故障隔离；后续内置页面也能接到这层。

## 允许修改的文件、目录与接口边界

- crates/just-plugin-host/**（新建，唯一所有者）
- fixtures/plugins/**（新建，测试夹具）

**接口边界：** pi-gpui docs/PLUGINS.md 是协议灵感；做不到兼容的细节写 README 和已知差异。manifest 仍用 plugin.json；贡献 enum 在 crate 内定义，不改 just-contracts。

## 禁止修改范围

不要改 just-ui/just-app/just-contracts 或其他 crate、根文件、docs、.scratch；不执行任意安装包、不联网。不要提交 Cargo.lock。

## 前置依赖

无。本票与 JA-01 解耦，可立即从当前 main 开工：当前 main 还没有根 Cargo.toml，所以你的 crate Cargo.toml 必须能独立构建（不要用 workspace 继承字段，也不要创建/修改根 Cargo.toml）。将来 JA-01 合并后，根 workspace 的 crates/* 会自动收录你的 crate。若 crate 路径或分支已存在，停下来报告。

## 交付内容（验收对象）

1. 插件目录：给一个 plugins_root 参数；每个子目录认 plugin.json（id,name,version,protocol,run...,contributes...）；兼容 pi-gpui protocol=1 命名，校验 id 前缀、可执行路径不能逃出插件目录；坏/版本不对 manifest 进诊断不崩溃。
2. 贡献模型 enum/struct：至少 Command（命令面板）、SidebarItem、RightPanelTab、SettingsSection、ComposerAction、Keybinding、StatusItem、ToolView/piExtension 引用；能注册、列目录、查找 id、路由 action 回调；本票只提供宿主/注册表，不渲染 UI。
3. 宿主：每插件 lazy 启动，stdin/stdout 严格行 JSON；每条消息 JSON 一行，协议 envelope 有 id/method/params 与 response/event/notification；请求有超时和并发 id 关联；stdout 仅协议、stderr 留诊断环；插件进程崩溃/挂起 -> 状态 unhealthy，不拖垮 host，下一次按显式重载才重启；关闭时回收子进程。可设置协议版本拒绝。
4. 测试 fixtures：echo 插件（node）、慢插件、崩溃插件、无效 manifest。测试：成功请求/事件、超时、崩溃隔离、非法 manifest、插件退出清理、贡献注册表幂等。

## 验收标准

- [ ] 在无根 Cargo.toml 的当前 main 上：cargo fmt --manifest-path crates/just-plugin-host/Cargo.toml -- --check；cargo test --manifest-path crates/just-plugin-host/Cargo.toml 全过；cargo clippy --manifest-path crates/just-plugin-host/Cargo.toml --all-targets -- -D warnings 无错。
- [ ] 一个 protocol=1 的 fixture 插件能被发现并回答 get_contributions；挂起或崩溃不阻塞主线程、不杀 host；超时可控。
- [ ] 不依赖任何 webview/Electron；不引入大运行时；git diff --name-only main...HEAD 只在允许路径。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --manifest-path crates/just-plugin-host/Cargo.toml -- --check
    cargo test --manifest-path crates/just-plugin-host/Cargo.toml
    cargo clippy --manifest-path crates/just-plugin-host/Cargo.toml --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/08-plugin-host，路径 D:/Project/just tree/08-plugin-host。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-08)。建议：feat(plugin): add manifest and contribution registry；feat(plugin): add JSONL plugin host with isolation；test(plugin): add fixture plugins and crash tests。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
