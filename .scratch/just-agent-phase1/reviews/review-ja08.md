【JA-08 审查退回 · 请修 3 项】

复跑 fmt、cargo test（31 passed）、clippy 全过，范围合规。但：
1. 阻断：PendingRequest::try_recv（host.rs:288-294）只看 channel try_recv，不查 deadline。request_async(...,100ms) 后 sleep 500ms 仍 Running/Ok(None)；只要调用方按文档用 try_recv 轮询就永不超时、不 unhealthy、不回收，违反“请求有超时/超时可控”。请让 try_recv 到 deadline 走和 wait 同样的 timeout 处理（移除 pending、mark_unhealthy、reap），别只靠 wait()。
2. 阻断：manifest 只查 run[0] 的路径（manifest.rs:382-391）；run[1..] 原样给 Command::args（host.rs:950-953），run:["node","../outside.mjs"] 会被正常发现并执行目录外脚本。请把脚本参数也限在插件目录内（或拒绝绝对/路径穿越）；加测试。
3. 建议修：ensure_started 先置 Running/放锁再 initialize，另一线程并发首请求可抢在 initialize 前发 request。请加 initializing 状态/锁等到 initialize 完成。
修后只跑相关测试 + cargo test -p just-plugin-host 一次 + fmt/clippy 一次，验证从简，回 commit SHA。
提醒：main 已前进，其他 worktree 在动，莫惊讶，不要 rebase，只你分支提交。
