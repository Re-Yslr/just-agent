# 03: pi RPC 桥与运行生命周期

**工单 ID：** JA-03  
**Blocked by：** 无（可独立开工）  
**计划波次：** Wave 1  
**状态：** 可认领（ready-for-agent）

## What to build（目标）

把“随应用内置 Node 24 + pi 1.12.0 的 RPC 子进程”封装成可靠、可测、不会卡住 UI 的 Rust 桥，并给出可复现的本地依赖 staging 脚本。

## 允许修改的文件、目录与接口边界

- crates/just-pi/**（新建，唯一所有者）
- scripts/stage-pi-runtime.ps1（新建）
- third_party/pi-runtime.lock.json（新建）

**接口边界：** 输出是纯库（被 JA-10 调用）。公共类型/方法写进 crate 的 rustdoc/README；不需要改 just-contracts，可把自有 PiEvent 提供转换供上层。

## 禁止修改范围

不改其他 crate、根 Cargo.toml、.gitignore、docs、.scratch。不要把 Node/pi 二进制或 node_modules 放进 Git；不要动系统已安装的 pi。不要写 UI。不要提交 Cargo.lock。

## 前置依赖

无。本票与 JA-01 解耦，可立即从当前 main 开工：当前 main 还没有根 Cargo.toml，所以你的 crate Cargo.toml 必须能独立构建（不要用 workspace 继承字段，也不要创建/修改根 Cargo.toml）。将来 JA-01 合并后，根 workspace 的 crates/* 会自动收录你的 crate。若 crate 路径或分支已存在，停下来报告。

## 交付内容（验收对象）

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

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --manifest-path crates/just-pi/Cargo.toml -- --check
    cargo test --manifest-path crates/just-pi/Cargo.toml
    cargo clippy --manifest-path crates/just-pi/Cargo.toml --all-targets -- -D warnings
    pwsh -NoProfile -File scripts/stage-pi-runtime.ps1 -VerifyOnly
    git status --short   # .runtime 等必须被忽略，不能成为待提交文件
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/03-pi-rpc-bridge，路径 D:/Project/just tree/03-pi-rpc-bridge。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-03)。建议：feat(pi): add JSONL RPC client and session supervisor；test(pi): add fake pi protocol fixtures；build(pi): add runtime staging script。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
