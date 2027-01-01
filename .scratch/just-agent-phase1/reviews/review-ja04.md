【JA-04 审查退回 · 请修阻断问题】

复跑：fmt、cargo test（26 passed）、clippy、pwsh 7.6.7 均过，范围合规。但发现：
1. 阻断：execution.rs:465-469 的 wrap_script_for_utf8 在用户脚本前插两行。真 pwsh 7.6.7 复现：param([string]$Name) 脚本报“param 不是可识别命令”但仍 exit0；using namespace System.IO 直接 ParserError exit1。用户脚本语义被改。请改成不改变用户脚本的编码方式（例如临时 UTF-8 .ps1 用 -File，或 -EncodedCommand/子块方案），并加 param([string]$Name) 与 using namespace System.IO 的回归测试。
2. 建议一起修：spawn 后才 job.assign 有竞态窗口（CREATE_SUSPENDED→assign→resume）；README 宣称 Start-Process 子孙也清但测试只覆盖 Process.Start，至少把竞态处理掉，声明按证据写。
其余验收没问题。修后只跑相关测试 + cargo test -p just-platform-win 一次 + fmt/clippy 一次，验证从简，回 commit SHA。
提醒：main 已前进，其他 worktree 在动，不要惊讶或 rebase，只在你的分支提交。
