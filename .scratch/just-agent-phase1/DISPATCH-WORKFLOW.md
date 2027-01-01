# 工作流派发记录 — 2026-12-30 14:27 local

架构确认后（Round 1–3 Q1–Q24）先补文档/工单，再按 6 个作者槽位动态派发（用户明确允许新增会话5、6以提速，不牺牲质量）。

## 当前（2026-12-30 14:27 local）

| 侧栏 | 工单/阶段 | 提示词 | 状态 |
|---:|---|---|---|
| 1 | 空闲 | — | JA-09 已合并 3ba3556；待 JA-13 合并后接 JA-14 |
| 2 | 空闲 | — | JA-02 已合并 6591059；待 JA-13 合并后接 JA-15/16 |
| 3 | JA-07 任务、时间线、侧边对话 | prompts/07-workbench-tasks-timeline-sidechat.md | 进行中 |
| 4 | JA-13 工作流核心协议 | prompts/13-flow-core.md | 进行中（写入 crates/just-flow-core） |
| 5 | JA-05 模型、提示词与权限服务 | prompts/05-provider-prompt-permission.md | 进行中 |
| 6 | JA-06 Skill/MCP 目录、分组与作用域 | prompts/06-skill-mcp-catalog.md | 进行中 |

- 2026-12-30：JA-02、JA-09 初审均发现必修问题，发回原会话原地修复；修复后 spec+standards 四份复审全部通过并合并（6591059、3ba3556，锁文件 a83b8ec）。主分支全量测试 204 passed、fmt/clippy 通过。
- 2026-12-30 14:27：用户要求速度慢时新增两个对话命名 5、6。已通过 DSH UI 创建并命名；先发送待命消息，随后由 lead 分别派发 JA-05（会话5）、JA-06（会话6）。

- 2026-12-30：会话4 的 JA-13 首次粘贴时误发了 JA-14（其依赖未合），随即停止该回合并发送更正，包含完整 JA-13 提示词。未创建 ticket/14-flow-ui 或对应 worktree；JA-13 worktree 已建立并开始写入 crates/just-flow-core。
- 会话1、2 修复合并后暂空闲，保留给 JA-13 合并后的 JA-14/15 立即可接。

## 下一批队列（按空槽动态放行）

1. JA-13 合入后：会话1/2 优先接 JA-14（flow-ui）、JA-15（flow-engine）；空出槽后接 JA-16（还需 02，已合）、JA-17（还需 08，已合）。
2. JA-05 合入后：JA-10、JA-11。
3. JA-10 + JA-13 + JA-15 + JA-06 全合入后：JA-18。
4. 全部前置合入后：JA-12 最终集成与实测。

## 派发原则

- 同一作者对话可在合并后接新票；新票从当时最新 main 另开 worktree，不复用旧分支。
- 最多 6 个作者槽；每次派发后更新 manifest.json、本文件与 README 当前状态。
- 作者提示词均由 issue 渲染为自包含文件；若后续 issue 改动，重新生成对应 prompt 后再派。

## 下一轮派发必加提醒（用户 2026-12-30 指示）

- 等下一轮再开始加入：本轮已派的 JA-05/06/07/13 **不追发、不打断**。从 JA-14 起，每次派发在提示词开头加入 CONTRACTS.md §10 的三条：优先从 pi/Codex/DSH/OpenCode 寻找灵感、不造轮子；纯 Rust 原生（GPUI，不引入外部 Web/语言壳层）；优雅克制、复用 just-ui/just-contracts。
- lead 此后合并完成的 Git 提交介绍/说明一律使用中文。
