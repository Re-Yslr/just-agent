# 可直接复制给其他对话的完整提示词 — JA-03

> 把下面整段复制到一个全新的 Agent 对话。它自包含，不依赖本对话上下文。

---

你是 Just Agent 项目的一名独立实现 agent，只负责本工单。

## 任务上下文

- 产品：Just Agent（简称 Just），Windows 11 x64 的 Rust + GPUI 原生中文 AI 工作台。
- 已批准方向：不引入 Electron/WebView；Rust/GPUI 前端；随应用内置 Node 24 与固定 pi 1.12.0，经 pi RPC/SDK 驱动；界面参考 Codex 桌面端（左单栏 + 中央对话 + 默认收起的右侧 Review 面板 + 整窗设置页）；中文为主；低占用。
- 仓库：D:/Project/12.29 Just Agent（共享 main 工作树）。基线提交：68cd9ca，main 当前只有 .gitignore 和 docs/gpui-rust-ai-agent-shortlist.md。
- 完整约定看仓库内 .scratch/just-agent-phase1/README.md、CONTRACTS.md 和本工单文件 .scratch/just-agent-phase1/issues/。
- 所有工单都是独立分支；不得在 main 工作树改文件，不得 push、不得设置 remote、不得自行合并。Cargo.lock 由协调者统一生成，任何实现 agent 都不提交它（cargo 改了它就不要 stage，必要时恢复）。
- 只允许写本工单列出的路径；禁止改动根 Cargo.toml、.gitignore、docs、.scratch、其他 crate。发现共享契约缺东西或文不对题时停下来报告，不要越界改别人的文件。

## 你的工单

**工单：JA-03 — pi RPC 桥与运行生命周期**
**前置依赖：** 无（可独立开工）

**目标：** 把“随应用内置 Node 24 + pi 1.12.0 的 RPC 子进程”封装成可靠、可测、不会卡住 UI 的 Rust 桥，并给出可复现的本地依赖 staging 脚本。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/03-pi-rpc-bridge" -b ticket/03-pi-rpc-bridge main
    cd "D:/Project/just tree/03-pi-rpc-bridge"
    git status --short

依赖门槛：无（可独立开工）。不需要等其他工单；直接从最新 main 创建 worktree 开工。当前 main 没有根 Cargo.toml，请按下方给本票的 --manifest-path 命令独立自验。

## 允许修改的文件、目录与接口边界

- crates/just-pi/**（新建，唯一所有者）
- scripts/stage-pi-runtime.ps1（新建）
- third_party/pi-runtime.lock.json（新建）

接口边界：输出是纯库（被 JA-10 调用）。公共类型/方法写进 crate 的 rustdoc/README；不需要改 just-contracts，可把自有 PiEvent 提供转换供上层。

## 禁止修改范围

不改其他 crate、根 Cargo.toml、.gitignore、docs、.scratch。不要把 Node/pi 二进制或 node_modules 放进 Git；不要动系统已安装的 pi。不要写 UI。不要提交 Cargo.lock。

## 必须交付

1. 按本机已安装的 @earendil-works/pi-coding-agent 1.12.0 docs/rpc.md / rpc-commands.md 的正式协议实现：一个会话一个 pi --mode rpc 子进程；可配置 node 可执行文件、pi cli、cwd、agent_dir、session_dir 和额外 args。不要 fork/改 pi 源码。
2. 严格 JSONL：从 stdout 字节流只按 LF 切（去掉可选 CR），绝不能按 U+2028/U+2029 切；支持 Unicode、大消息、分片、CRLF。所有请求带唯一 id 并与 response 异步关联（可并发多个请求）。持续读 stdout；有界通道/队列 + 合帧背压，不阻塞 UI。stdout 永不写日志；stderr 进有界环形诊断。
3. 归一事件：至少 message delta（文本/思考）、tool start/update/end、run 状态（收到 agent_settled 才是真结束，agent_end 不是）、错误/自动重试/压缩/队列；扩展 UI request 需向上层暴露为待回答 InteractionRequest，不能吞掉。命令封装至少：prompt、steer、follow_up、abort、set_model、set_thinking_level、get_state、get_messages、get_session_stats、get_entries、get_tree、new_session、fork、clone。未知事件/字段向前兼容保留。
4. 生命周期：lazy spawn、有序关闭（先关 stdin -> 等 -> 超时再杀）、Windows Job Object/等价机制确保子进程树不残留、异常退出输出结构化错误并可重开同一会话文件。空闲挂起/最多 2 个热进程的策略以可调用 API 提供，不在库中擅自计时启线程（或做 opt-in）。
5. scripts/stage-pi-runtime.ps1：把本机 Node 24 与 pi 1.12.0 复制到 .runtime/pi（.gitignore 已忽略 .runtime），记录版本与校验到 third_party/pi-runtime.lock.json；支持 -VerifyOnly，退出码可判断；失败给中文说明。测试可以临时路径。
6. tests/fixtures 下提供 fake pi Node 脚本，覆盖：粘连/分片 JSON、字符串内 U+2028、乱序响应、超时、背压、大输出、stderr 噪声、异常退出、正常关闭；测试不依赖模型网络。可另跑 pi --version 证明实际 1.12.0。

## 验收标准

- [ ] 在无根 Cargo.toml 的当前 main 上：cargo fmt --manifest-path crates/just-pi/Cargo.toml -- --check；cargo test --manifest-path crates/just-pi/Cargo.toml 全过；cargo clippy --manifest-path crates/just-pi/Cargo.toml --all-targets -- -D warnings 无错。（JA-01 合并后由 lead 用 cargo test -p just-pi 复验。）
- [ ] fake host 测试证明解析不因 U+2028 切错、按 id 对应、agent_settled 才结束提示、取消后无子进程。
- [ ] pwsh -File scripts/stage-pi-runtime.ps1 -VerifyOnly 在当前机器成功或给出明确阻塞原因；没有把大文件加入 git。
- [ ] git diff --name-only main...HEAD 仅允许路径。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --manifest-path crates/just-pi/Cargo.toml -- --check
    cargo test --manifest-path crates/just-pi/Cargo.toml
    cargo clippy --manifest-path crates/just-pi/Cargo.toml --all-targets -- -D warnings
    pwsh -NoProfile -File scripts/stage-pi-runtime.ps1 -VerifyOnly
    git status --short   # .runtime 等必须被忽略，不能成为待提交文件
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/03-pi-rpc-bridge 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-03)。建议：feat(pi): add JSONL RPC client and session supervisor；test(pi): add fake pi protocol fixtures；build(pi): add runtime staging script。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。



## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
