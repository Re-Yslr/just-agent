# 16: 工作流地图与 Run 检查点持久化

**工单 ID：** JA-16
**Blocked by：** JA-13、JA-02（均已合并）
**计划波次：** 6（工作流持久化）
**状态：** 等待 JA-13 与 JA-02 合并

## What to build（目标）

持久化一张工作区地图、不可变 Run 快照、节点尝试/交付与检查点；让应用重启、失败与继续都能从最后成功点恢复且不重复已完成工作。

## 允许修改的文件、目录与接口边界

- crates/just-store/**（在 JA-02 合并后的基座上扩展；唯一写者）

在现有 SQLite store 中新增工作流表与 API，并实现 just-flow-core 的 FlowRepository 端口（或其适配器）；保证与既有 store API、迁移、scope 规则兼容。仅依赖现有 rusqlite/serde 与新 just-flow-core，不引入异步数据库。

## 禁止修改范围

不改 just-contracts、just-flow-core、just-flow-engine、UI 或其他 crate；不改既有表语义破坏测试；不写用户真实数据库；不要提交 Cargo.lock。

## 前置依赖

JA-13、JA-02（均已合并）。不到交付时点不要开工；缺前置 API 时停并报告。

## 交付内容（验收对象）

1. 版本化 migration/扩展：新增 flow_maps（workspace_id 唯一、document_json、revision、时间）、flow_runs（id、workspace/map、快照 JSON、状态、原因、轮次、创建/更新/结束时间）、flow_checkpoints（run/seq、种类、节点 id、round/attempt id、payload JSON、时间）、flow_deliveries（唯一 run/round/目标或边/attempt 约束）、必要的索引。迁移从既有 schema 版本平滑升级且新库一次完成；与旧数据共存。
2. MapRepository：load returns None if absent；save 乐观并发（expected_revision→increment；冲突返回可读错误不覆盖）；deleted/missing 处理；图 JSON 用 just-flow-core 文档并验证 schema_version；列表按 workspace。每个 Workspace 恰一张，不跨 workspace 串图。
3. RunRepository：原子创建 Run + 不可变快照（一图仅一活跃：partial unique index 或事务检查）；状态转换检查合法路径并持久化 reason；append checkpoint + projections in one transaction；按 id/地图/状态查询与历史列表；重启时将遗留 Running 标为 Interrupted（不改已完成检查点）；永久保留已完成结果/快照供回看。
4. 幂等与 Continue：同一 attempt_id/round 的重复写入不产生重复交付；已成功 agent 回合输出、dispatch 投递、merge/judge 结果和插件结果可完整取回，供引擎 Continue 只补未完成步骤；被中断 Agent 的“待继续”状态可表达（引擎负责决定继续请求，store 不调用模型）。
5. 实现/适配 just-flow-core 的 FlowRepository trait（按实际合并 API；若 trait 需要调整，先报告 lead 而不是复制 DTO）；提供可直接在内存连接上测试的公开 API 与 README。
6. 测试：全新库迁移、从 JA-02 旧版本升级、 reopened DB 读回同一图与 revision；乐观锁冲突；一图多 Run 历史；二活跃 Run 被拒；checkpoint 原子性（模拟写失败不半写）；重复 attempt 幂等；模拟 Running→Interrupted→Continue 后 completed 结果完全复用无覆盖；大文本/快照规模 sanity。既有 just-store 测试全部仍过。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-store 全过；cargo clippy --offline -p just-store --all-targets -- -D warnings。
- [ ] git diff --name-only main...HEAD 只在 crates/just-store/；依赖方向不含 UI/pi/gpui/plugin。
- [ ] 现有 scope/CRUD 测试不回归；工作流持久化/恢复/幂等测试真实通过。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-store
    cargo clippy --offline -p just-store --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 从最新 main 开仓库外 worktree：ticket/16-flow-store，路径 D:/Project/just tree/16-flow-store。不切共用 main。
- 只提交允许路径；不 push、不设置 remote、不自行 merge/rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、.runtime、临时文件。
- conventional commits 含 (JA-16)。建议：feat(store): add workflow map run and checkpoint schema；feat(store): implement repository idempotency and recovery；test(store): cover migrations conflicts and resume reads。
- 完成后回报：工单号、分支/worktree、commit SHA、文件、逐条真实验证输出、偏离/风险。失败照实写。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条验收并实跑。通过后 lead rebase + --no-ff merge。
