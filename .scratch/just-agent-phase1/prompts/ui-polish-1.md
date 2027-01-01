# UI 整改任务 — 会话1（接 JA-01，frontend-design）

你是上一轮 JA-01 的 UI 作者，界面由你负责。JA-01 已由 lead 审查合并（merge ea9aeed）。现在按用户最新反馈做 UI 整改。这不是新工单，不要改业务架构。

## 用户反馈（原话关键）

- “问题还是很多 一些图标很丑”
- “我需要默认黑夜模式”
- “文字与拓展箭头、图标等要对齐 图标风格等等也要一致”
- “不要添加太多小字 改为鼠标悬停出现说明”
- “不要有很重的ai味”
- “图标来源可以去搜索同一个来源的开源图标包 要极简”

## 开始前

先加载并严格按 frontend-design 技能（/frontend-design）的指南做一次完整的设计整改：先定一个克制、清晰、非模板化的方向，再实施。这是去 AI 味的关键。

## 必须完成

1. 默认黑夜模式：app 启动（包括默认 CliOptions/ThemeMode/ShellState）必须默认深色；浅色切换仍可用、切换不闪。更新原来断言默认浅色的测试。
2. 图标：禁用现在的文字字符/emoji 假图标（如 ◇ ❖ ⟳ 等）。统一从同一个开源极简图标包取用，推荐 Lucide Icons（https://lucide.dev，ISC，https://github.com/lucide-icons/lucide）。只选同一套、统一 24×24 网格、统一 stroke 线宽与尺寸；把用到的少量 SVG path 内嵌为 crates/just-ui/src/icons.rs 并标注来源与许可，不引新运行时依赖。不要混用多套图标包或自制混合风格。
3. 对齐：文字、展开箭头（chevron）、图标、徽标在每一行用统一的垂直中线与间距 token 对齐；左栏行、顶栏、菜单项、设置导航逐项检查。
4. 去小字噪声：不要到处加说明小字。说明性文字改成鼠标悬停 tooltip（可用 GPUI 的 hover 状态做轻量 tooltip/aria description），不悬停不出现；只保留最必要的标签。
5. 去 AI 味：少而精、冷静、高密度、克制。不要渐变、紫色、玻璃拟态、重阴影、圆角大卡、花哨发光、过多胶囊/徽标。风格对齐 Codex 桌面端的平实工具感；图标极简、线细、一致。
6. 一致性：颜色/间距/字阶/圆角只用 theme token，不留硬编码颜色；所有可点击控件有 hover/focus/active 状态与键盘焦点；中文文案简洁。

## 工作目录（新开一个 worktree）

你旧的 ticket/01-foundation-codex-shell 已被 lead rebase 并合入 main（merge ea9aeed），不要复用旧分支继续提交。请从最新 main 新建：

    cd "D:/Project/12.29 Just Agent"
    git log --oneline -8 main
    git worktree add "D:/Project/just tree/ui-polish-1" -b ticket/ui-polish-1 main
    cd "D:/Project/just tree/ui-polish-1"
    git status --short

允许修改：crates/just-ui/**、crates/just-app/**。不要改根 Cargo.toml、.gitignore、.scratch/**、docs/** 或其他 crate；不提交 Cargo.lock/构建产物。

## 并行与 git 提醒（重要）

现在不是只有你在改仓库：其他作者在各自的 ticket/* 分支和独立 worktree 上提交，lead 会持续把其他票 rebase 并合入 main。你工作期间看到 main HEAD 前进、git worktree list 多出别的工作树、git log 多了 merge(JA-xx)：这是完全正常的，不要惊讶，不要因此停下来问，也不要 reset / checkout / clean 别人的目录或分支。只在自己的 ticket/ui-polish-1 分支上做；不要自行 rebase/merge main。lead 最后会替你 rebase。

## 验证从简（用户特别交代）

不要花大量时间做很详细的验证：改完只跑一次最基本检查即可（cargo fmt --all -- --check；cargo check -p just-app；cargo test -p just-ui -p just-app；cargo run -p just-app -- --self-check），再启动看一眼深浅色。不要穷举尺寸矩阵/压测，不要写长报告。真实结果一行带过，没过就如实说。

## 提交与回报

提交信息小写 conventional 且含 (UI)，例如 fix(ui): dark by default and unified lucide icons。完成后简短回报：分支、commit SHA 列表、改动文件、一行实际验证结果。不要把大段细节写进回复。


## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
