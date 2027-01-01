【JA-03 审查退回 · 请修 3 项后回报】

lead 复跑你的分支：fmt、cargo test（42 passed）、clippy、stage -VerifyOnly 全过，范围合规。但审查发现以下阻断问题，请在同一 ticket/03-pi-rpc-bridge 分支补 commit 修复（不要新开 worktree）：
1. take_interaction(id) 会把请求从 interactions 移除（session.rs:342-347），而 README 推荐之后调用 respond_interaction；后者找不到 id 直接 InvalidArgument——按文档先取再答永远失败。请让 take→respond 可用（take 只读不删，或 respond 接受已取出的）。
2. respond_interaction 先从 list.remove 再从 writer try_send；QueueFull/Closed 时请求已被删，重试 InvalidArgument，dialog 永远无法回答。请先成功发送再移除，或失败不丢。
3. on_process_exit 先放 state 锁再 take 全部 pending / clear interactions（session.rs:1099-1125），可能与新的 ensure_started generation 的 request 交叉，用旧 exit 清掉新请求。请给 pending/interactions 加 generation（或全程持锁）。
顺手：ProcessExited 用 try_send，队列满可丢，至少别让 README 的“必发/不丢”承诺与实现矛盾。

修后：只跑针对这些点的测试 + cargo test -p just-pi 一次 + fmt/clippy 一次即可（用户要求验证从简，不写长报告）。回复：commit SHA + 改了什么。
提醒：main 已因 JA-01 合并前进，其他 ticket 也在别的 worktree 提交；别惊讶、别 rebase/reset 别人的东西，只在你的分支提交，lead 会 rebase。
