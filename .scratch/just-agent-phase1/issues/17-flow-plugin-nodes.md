# 17: 进程外自定义工作流节点与示例

**工单 ID：** JA-17
**Blocked by：** JA-13、JA-08（均已合并）
**计划波次：** 6（工作流扩展）
**状态：** 等待 JA-13 与 JA-08 合并

## What to build（目标）

让第三方可以通过装文件夹添加自定义节点：清单可发现、参数可校验、调用经进程外插件宿主隔离执行、失败可诊断且不拖垮应用；交付一个真实可运行的示例节点。

## 允许修改的文件、目录与接口边界

- crates/just-plugin-host/**（在 JA-08 合并基座上扩展）
- fixtures/plugins/**
- examples/workflow-plugins/**（新建，第三方示例节点）

复用并扩展现有 just-plugin-host 的进程外 JSONL 协议与贡献注册；依赖 just-flow-core 的节点描述/参数 schema。内置与第三方节点共享描述协议；不加载 Rust 动态库、不引入 WebView/网络服务或新进程管理框架。

## 禁止修改范围

不改 just-contracts、just-flow-core、just-flow-engine、just-flow-ui、just-app、just-store 或根文件；不执行任意用户命令；不连接外部网络；不要提交 Cargo.lock。

## 前置依赖

JA-13、JA-08（均已合并）。不到交付时点不要开工；缺前置 API 时停并报告。

## 交付内容（验收对象）

1. 扩展 plugin.json contribution：新增 workflowNodes（或与 just-flow-core 描述一致的名称），每项含带插件 id 前缀的节点类型 id、中文显示名/说明、输入/输出端口（名、数据类型、multi）、参数 JSON Schema（使用 core 校验子集）与可选入口信息。普通插件无 workflowNodes 时行为不变；坏贡献进诊断且其余仍可用。
2. Manifest/发现校验：节点类型 id 前缀与唯一性、端口名唯一/非空、保留端口名冲突、参数 schema 合法、多连接限制；同时新增 registry 可查询节点类型列表/详情，供 UI/引擎使用。校验失败不让 host panic。
3. Host 执行 API：按 (plugin_id, node_type_id, params, inputs, run_id/node_id/attempt_id 幂等键, timeout) 通过现有 JSONL request/event 机制调用插件，请求动作/消息格式文档化并加入 protocol fixtures；严格校验结果是否符合输出端口与类型，大小上限/超时/stderr 截断保留；未知类型、参数错误、崩溃、超时、坏 JSON/错误输出、路径越界分别返回结构化中文错误并隔离，后续调用仍可用（必要时重启插件）。
4. 实现 just-flow-core 的 PluginRuntime 端口（或其适配器），让引擎只经端口调用；示例与测试不依赖引擎内部类型。最少必须提供与插件示例一致的自测/集成测试。
5. 交付至少一个非内置示例节点（如文本处理/统计类），放在 examples/workflow-plugins/<name>/，含 plugin.json、可运行 Node 脚本、README 如何安装/配置/参数与输出示例。它必须用参数并可产生声明输出；另在 fixtures 增坏参数/坏输出/崩溃/超时/协议错等测试插件。
6. 测试：manifest/registry 解析与坏清单；参数 schema 非法诊断；合法调用端到端（spawn Node fixture）并验证输出；超时/崩溃/坏输出故障隔离与后续健康调用；幂等键原样带给插件；非 workflow 插件回归；Node 示例可通过命令自测。所有测试离线且不碰真实用户插件目录。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-plugin-host 全过；cargo clippy --offline -p just-plugin-host --all-targets -- -D warnings。
- [ ] git diff --name-only main...HEAD 只在允许路径；示例 Node 自测真实通过。
- [ ] 无动态库加载/网络/WebView；故障阻断、诊断与后续健康调用有测试证据。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-plugin-host
    cargo clippy --offline -p just-plugin-host --all-targets -- -D warnings
    node examples/workflow-plugins/<示例名>/selftest.mjs   # 以 README 实际命令为准
    git diff --name-only main...HEAD

## 分支与提交要求

- 从最新 main 开仓库外 worktree：ticket/17-flow-plugin-nodes，路径 D:/Project/just tree/17-flow-plugin-nodes。不切共用 main。
- 只提交允许路径；不 push、不设置 remote、不自行 merge/rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、node_modules、.runtime、临时文件。
- conventional commits 含 (JA-17)。建议：feat(plugin): add workflow node contribution and registry validation；feat(plugin): execute custom workflow nodes with fault isolation；test(plugin): cover schema failures crash timeout and example node；docs(plugin): add installable workflow node example。
- 完成后回报：工单号、分支/worktree、commit SHA、文件、逐条真实验证输出、偏离/风险。失败照实写。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条验收并实跑。通过后 lead rebase + --no-ff merge。
