# JA-24 UI 打磨走查记录（ticket/24-ui-polish）

基线：`main` 合并提交 `4d43fa8`。分支：`ticket/24-ui-polish`。

改动范围：仅 UI / 视觉与相关文档——`crates/just-ui/**`、`crates/just-app/**`、`crates/just-chat-ui/**`、`crates/just-flow-ui/**`、`crates/just-settings-ui/**`、`crates/just-workbench-ui/**`、`README.md`、`crates/just-app/README.md`、`docs/acceptance/24-ui-polish-review.md`。
未改 `just-session` / `flow-engine` / `flow-bridge` / `store` 等业务 crate，未改业务契约；`Cargo.lock` 未提交（本次也没有新增依赖）。

## 0. 结论摘要

- 点名问题 1（左下角全宽“主题：深色”大开关）：已移除，改为 Codex 式紧凑底部工具行（设置图标 + 主题图标 + 右侧安静的状态说明），保留 `toggle-theme` / `open-settings` 元素 id、`Ctrl+Shift+L` 快捷键与 设置 → 外观 的主题切换。
- 点名问题 2（暗色死黑）：`ThemeColors::dark()` 重做为分层 neutral graphite（背景 `#191919`、侧栏/标题栏 `#151515`、面板 `#212121`、elevated `#282828`、边框 `#303030`、输入 `#1B1B1B`），小字对比度提高（muted 在画布/侧栏 ≥ 4.5:1），加细边线、静态微渐变、弹层阴影、地图点阵与空态细环舞台。强调色仍是黑白灰；danger 仅错误/破坏性操作使用。
- 追加要求 1（无边框窗口 + 自绘标题栏）：`TitlebarOptions::appears_transparent = true` + `render_titlebar()`；拖拽、双击最大化、最小化/最大化(还原)/关闭由 `window_control_area(Drag/Min/Max/Close)` 交给 Windows 原生处理；窗口缩放与 960×600 最小尺寸保留；系统紫色标题栏不再出现。
- 追加要求 2（两套图标）：exe / 任务栏 / 窗口图标用白底 `Just.png`（256 PNG + 多尺寸 ICO，`build.rs` 经 `rc.exe` 嵌入资源 id 1）；应用内标题栏 / 侧栏品牌 / 空态用透明底 `Just-a.png` 的 9×9 像素表（27 个亮格）整格绘制，截图确认 J 清晰可见。

## 1. 点名问题 1：移除左下角全宽明暗切换

- `crates/just-app/src/app.rs` `render_sidebar()` 底部原本是两枚全宽 Ghost 按钮（“设置”“主题：深色”）。现在替换为 `sidebar-tools` 紧凑行（高 44px）：
  - 左：`components::icon_button(open-settings, Icon::Settings)`（aria_label “设置”），点击 `open_settings`；
  - 左二：`components::icon_button(toggle-theme, Sun|Moon)`（aria_label “切换到浅色/深色 · Ctrl+Shift+L”），点击 `toggle_theme`；
  - 右：micro 文案 `深色/浅色`（hover 时切换为按钮提示，来自 `footer_hint` 状态，纯展示）。
- 证据：`crates/just-app/src/app.rs:2032`（`sidebar-tools` 行）、`:2042`（`open-settings`）、`:2051`（`toggle-theme`）。快捷键绑定未动：`bind_app_keys` 里 `ctrl-shift-l → ToggleTheme`（`app.rs:176-182`）。
- 同时降权侧栏其它按钮，建立主次：
  - “新对话”由全宽 Primary（白块）改为紧凑 Secondary（auto 宽、32px 高）；
  - “添加工作区”从全宽 Secondary 改为「工作区」标题右侧的 28px `+` 图标按钮（同一元素 id `add-workspace`，aria_label “添加工作区”）；
  - 空态/设置页仍各只有一个 Primary 动作。
- `just-ui::shell::CodexShell` 静态壳的底栏本来就是紧凑图标行，本次仅统一 `icon_button` 焦点环，未改语义。

## 2. 点名问题 2：暗色不再死黑（含亮色）

`crates/just-ui/src/theme.rs`：`ThemeColors` 新增 `background_top`、`sidebar_top`、`elevated` 与静态 `canvas_wash()/sidebar_wash()`（linear gradient）。所有视图仍只读语义 token，没有硬编码彩色。

| 角色 | 暗色（旧 → 新） | 亮色（新） |
| --- | --- | --- |
| background | `#0E0E0E` → `#191919` | `#F2F0EB` |
| background_top | — → `#1D1D1D` | `#F4F2ED` |
| sidebar（标题栏同色） | `#0A0A0A` → `#151515` | `#ECE9E2` |
| surface | `#161616` → `#212121` | `#FBFAF7` |
| elevated（模态/菜单/命令面板/toast） | — → `#282828` | `#FDFCF9` |
| surface_muted | `#1C1C1C` → `#1E1E1E` | `#EFEDE7` |
| border / border_strong | `#272727`/`#3E3E3E` → `#303030`/`#414141` | `#DCD8CF`/`#C4C0B6` |
| 输入框 | `#131313` → `#1B1B1B` | `#FDFCF9` |
| hover / selected | `#1F1F1F`/`#2C2C2C` → `#242424`/`#2C2C2B` | `#E8E5DE`/`#E0E0DC` |
| text_primary / secondary / muted | `#EBEBEB`/`#A3A3A3`/`#737373` → `#F1EFEB`/`#C0BDB6`/`#97948D` | `#1F1D1A`/`#55514B`/`#6B665E` |
| accent / accent_hover / accent_foreground / accent_soft | `#E6E6E6`/`#F4F4F4`/`#111111`/`#2B2B2B` → `#E9E8E5`/`#F6F5F2`/`#171717`/`#2D2C2A` | `#2B2B29`/`#171715`/`#F5F5F2`/`#E6E6E2` |
| danger / danger_soft | `#D6B0A8`/`#2E2422` → `#D9AFA4`/`#302521` | `#855F57`/`#F2E9E5` |
| overlay | `#000000B3` → `#0B0B0BD9` | `#1F1D1A66` |

- 证据：`theme.rs:135`（`dark()`）、`:102`（`light()`）、`:89/:98`（wash）、`:15` 起为新增测试。
- 对比度（由 `theme::tests::readable_text_contrast_in_both_modes` 断言）：主文本 ≥ 7:1、次文本 ≥ 4.5:1、**muted 在背景与侧栏 ≥ 4.5:1**、accent 家族近无彩（通道差 ≤ 0.02）、danger 低饱和暖色（sat ≤ 0.36）且 `r ≥ g ≥ b`。
- 字号/度量：`micro 11.5 / xs 12.5 / sm 13.5 / base 14.5`（原 11/12/13/14），`control 32`、`row 32`、`field 36`、`top_bar 48`（原 30/30/34/44），`badge` 20 改 6px 圆角 + MEDIUM 字重。
- 层次手段（全部静态）：
  - 侧栏/标题栏 `#151515`，内容区 `#191919`，卡片/输入用更亮一档 + 1px 边线；模态/右键菜单/命令面板/toast 用 `elevated` + `border_strong` + `shadow_md/lg`；
  - 空态：48px 品牌纸色 tile（36px 像素 J）+ 360px 细环圆盘（`background_top` 填充 + `border` 1px，opacity 0.75）+ 20px 标题 + 说明 + 一个 Primary + `Ctrl+B / Ctrl+Shift+L` 快捷键提示（`app.rs:2419`、`app.rs:4101`）；
  - 地图画布：世界坐标点阵（间距 32 世界单位、缩小时自动翻倍、每帧最多 120×120 点、颜色 `border`），随平移/缩放重绘、空闲不排帧（`crates/just-flow-ui/src/view.rs:2170`，挂载于 `:2029/:2051`）；
  - 代码块/工具卡/通知条/任务卡全部走 surface / border / muted 层次。

## 3. 追加要求 1：无边框窗口 + 自绘标题栏

- `crates/just-app/src/main.rs:348`：`TitlebarOptions { title: Some("Just Agent"), appears_transparent: true, .. }`。gpui-platform-windows 走 `hide_title_bar` 路径（WM_NCCALCSIZE 去掉系统标题栏；保留 `WS_THICKFRAME`、`WS_MAXIMIZEBOX`、`WS_MINIMIZEBOX`、`WS_SYSMENU`、`WS_EX_APPWINDOW` 与 `window_min_size = 960×600`）。
- `crates/just-app/src/app.rs:3580` `render_titlebar()`（高 36px，`bg = sidebar`，下边线）：
  - 左：22px 品牌 tile（透明 J on paper）位于 `window_control_area(Drag)` 的 `app-titlebar-brand` 上；
  - 中：`app-titlebar-drag`（flex_1，`Drag`）——拖拽移动、双击最大化、右键系统菜单由 Windows 的 `HTCAPTION` 默认行为处理；
  - 右：`window-minimize`(Min) / `window-maximize`(Max；图标由 `window.is_maximized()` 在 `Square`/`Copy` 间切换，最大化时自动还原) / `window-close`(Close)，各 46×36，hover 用 `hover` 底色（全中性、无红色装饰）。
- 点击动作由 gpui-platform-windows 的 `window_control_area` + `handle_nc_mouse_up_msg`（`HTMINBUTTON`→`SW_MINIMIZE`；`HTMAXBUTTON`→ 切换 `SW_MAXIMIZE/SW_NORMAL`；`HTCLOSE`→`WM_CLOSE`）执行；未新增 `on_click` 重复触发。
- `crates/just-ui/src/icons.rs` 新增三个 Lucide 源图标：`minus` / `square` / `copy`（窗口控制用）。
- 快捷键不受影响：`key_context("JustApp")` 与 `on_action` 仍在根元素上（标题栏只是 root 的第一个 flex 子项）；未新增动画，`reduce_motion` 下无差别。
- 实测探针（PowerShell 对测试进程自己的窗口发 `GetWindowLongPtr` / `WM_NCHITTEST` / `WM_CLOSE`，脚本在 `.scratch/verify_window.ps1`，不入库）：
  - `style=0x14CF0000`：`thickframe=yes maxbox=yes minbox=yes sysmenu=yes appwindow=yes`；
  - `dpi=144 client=1920x1230`（= 1280×820 @150%），说明 1280×820 的 GPUI 视口未被标题栏吃掉；
  - `WM_NCHITTEST`：`top-edge → 12 (HTTOP)`、`left-edge → 10 (HTLEFT)`（自绘边框的手工缩放命中生效）；`WM_CLOSE → 进程 0 退出`；
  - 指向标题栏 / 三个按钮的 `WM_NCHITTEST` 在无真实鼠标移动时返回 `HTCLIENT(1)`（GPUI 的 `mouse_hit_test` 依据真实指针位置刷新），因此 Drag/Min/Max/Close 的命中码未能在无输入合成的前提下采样——列为未测（见第 8 节）。

## 4. 追加要求 2：两套图标

- 生成脚本：`crates/just-app/assets/generate_icons.py`（Pillow，所有缩放 `Image.Resampling.NEAREST`；读根目录用户提供的 `Just.png` 与 `Just-a.png`）。
- exe / 任务栏 / 窗口（白底 `Just.png`）：
  - `crates/just-app/assets/just-icon-256.png`（256×256，978 bytes，最近邻）；
  - `crates/just-app/assets/just-icon.ico`（16/20/24/32/40/48 用 BMP-DIB 帧、64/128/256 用 PNG 帧，27,873 bytes）；
  - `crates/just-app/build.rs`：`find_rc()` 查 `RC_EXE`/PATH/Windows Kits 最新版本 → `rc.exe /nologo /fo out.res out.rc` → `cargo:rustc-link-arg-bins=<res>`；`.rc` 内容为 `1 ICON "...just-icon.ico"`（资源 id 1 正是 gpui-platform-windows 运行时 `LoadImageW(module, PCICON(1))` 取窗口/任务栏图标的 id）。找不到 rc.exe 时 `cargo:warning=...` 并跳过，不使构建失败。
  - 验证：PowerShell `[System.Drawing.Icon]::ExtractAssociatedIcon(target/debug/just-app.exe)` 得到 32×32 图标，角像素 `(255,255,255,255)`、主体 `(118,66,138,255)` —— 白底紫 J（`.scratch/shots/exe-icon-32.png`）。
- 应用内（透明底 `Just-a.png`）：
  - GPUI 0.3 的 `Svg` 元素把 SVG 栅格化为**单色 alpha mask**再用 `text_color` 上色（`gpui/src/elements/svg.rs` + `svg_renderer.rs::render_alpha_mask`），多色像素 J 用 `svg()` 会变单色/不可用；因此改为**整格矩形绘制**：
  - `crates/just-ui/src/brand_pixels.rs`（由脚本从 `Just-a.png` 生成）：`GRID=9`、`PIXELS: &[Pixel]` 27 个亮格，保留了 `#76428AFF`、`#4B692F81`、`#4B692FC1` 原色/半透明；
  - `crates/just-ui/src/brand.rs:19` `mark(size)`：9×9 相对定位的纯色 rect 子元素（cell = size/9）；`tile(theme, chip, mark)`：暖纸色 `#F2EFE9` 圆角纸片 + 主题相关细边 + `shadow_xs`；尺寸只使用 9 的整数倍（18/27/36），整格落在像素上不模糊；
  - 使用位置：标题栏 `brand::tile(theme, 22, 18)`（`app.rs:3580` 附近）、侧栏 header `tile(26, 18)`、ChatView 空态 `tile(36, 27)`（`just-chat-ui/src/view.rs`）、App 空态 `tile(48, 36)`（`app.rs:2419`）；
  - `crates/just-app/assets/just-mark-256.png`：透明底 256×256 参考图（不入 UI 绘制路径）。
  - 图标本身的紫/橄榄色只出现在品牌 tile 内；UI 强调色仍全部是黑白灰（theme 测试断言）。

## 5. 全局走查修复清单

在 1280×820 与 960×600 两个尺寸、暗/亮两套主题下逐屏截图检查后修复：

- 侧栏：
  - 工作区名/路径、对话标题单行 `truncate()`（不再挤压徽标）；`badge` 加 `flex_none()`；选中行 1px 边框 + `selected` 底色（`app.rs` `render_workspace_row` / `render_conversation_row`）；选中对话的操作行 `flex_wrap()`；
  - 底部紧凑工具行（见 §1）；“新对话”降为紧凑 Secondary；`+` 添加工作区图标按钮。
- 顶栏：工作区块改为 `flex_1 min_w_0 overflow_hidden` + 路径 `truncate()`（960 宽下不再把 对话/地图/审阅 挤出右边界）。
- 聊天（`crates/just-chat-ui/src/view.rs`）：
  - header 标题 `min_w_0 truncate()`；右侧提示词标签 `flex_none + max_w 200 + truncate`；
  - Composer 工具栏 chips `flex_wrap()`（审阅打开/960 宽时 2–3 行，不再横向溢出）；
  - 会话空态用品牌 tile 替换 Sparkles 图标。
- 审阅 / Workbench：
  - 6 个 tab `flex_wrap()`；
  - `task_board.rs::render_tree_row` 重排：状态 pill + 标题列（`line_clamp(2)`）+ 28px 编辑图标按钮；进度条/百分比/备注（单行省略）放标题下方 meta 行；备注不再把标题挤成一字一行；看板列 `flex_wrap()` + `min_w 132`；
  - `timeline.rs`：叶子标题 `truncate()` 单行省略；轮次标题/计数 `min_w_0` + `line_clamp(2)`；“展开/收起 + 状态 pill” `flex_none` 固定右侧不收缩；
  - 修复了任务板与时间线在 336px 审阅栏中标题被挤成 1–2 字一行、文字冲出卡片、状态徽标被挤出屏的问题。
- 地图（`crates/just-flow-ui/src/view.rs`）：
  - 右键菜单、命令面板、模型/思考强度子菜单改用 `elevated` + `border_strong` + `shadow_md`；
  - Inspector 绑定区标题由重复的“绑定对话”改为「更换绑定」，长对话名 `truncate()`；
  - 画布加入静态点阵（见 §2）。
- 设置（`crates/just-settings-ui`）：
  - `choice_button` 选中态从实心 `accent`（近白块）改为 `accent_soft` 填充 + `border_strong` + `text_primary`（克制，仍清晰）；
  - 4 处设置模态面板（确认/提供商/模型/提示词编辑器）改 `elevated` + `border_strong` + `shadow_lg`；
  - 通用页默认权限说明与权限页三档标题的重复前缀（“完全访问：完全访问：”“只读 · 只读：”）已去除（`render.rs:611`、`render_permissions.rs`）；
  - 8 个分区均截图检查（见 §7）。
- 模态（`just-ui/src/components.rs::modal`）：面板宽 440、`max_h 560` + 内部 `overflow_y_scroll`（960×600 下“启动工作流”等长表单完整可见）、`elevated` + `border_strong` + `shadow_lg`；遮罩覆盖包括标题栏在内的整窗。
- 错误条（`app.rs` render）：原为 `absolute bottom 84` 居中浮层（会盖住 Composer 输入行）→ 改为正常文档流底部条（`flex_none`，`danger_soft` 背景 + 下边线 danger，全宽，可关闭），不再遮挡任何控件（`c-dark-error.png`、`e-min-error.png`）。
- Toast：会话视图下 `bottom = 176`（浮在 Composer 之上，包括两行工具条时）；其它页面 `bottom = 24`；不再盖住权限/模型/思考 chips 或发送按钮（`app.rs::render_toast`）。
- 按钮/控件（`just-ui/src/components.rs`）：Ghost 变体透明背景（原来在 surface 上画 canvas 色块）、`icon_button` 加 `focus_visible` 焦点环、`badge` 6px 圆角 + MEDIUM、`dropdown_menu/context_menu/toast` 层级统一、模态/弹层阴影降一档（`shadow_md/lg`）。

## 6. 动效

- 未新增常驻动画、定时器或 ticker。标题栏、错误条、空态舞台都是静态；地图点阵只在视口变化的那一帧重绘。
- 既有 `just-ui::motion::reveal` 路径未改：`RevealSpec` 在 reduce_motion=true 时返回 `None`，直接终态；旧测试未删、全部保留（`just-ui` motion 测试、`just-settings-ui` motion 测试、`just-workbench-ui`、`just-chat-ui` 等）。

## 7. 实跑命令与数字

```powershell
cargo fmt --all -- --check            # 通过
cargo test --workspace --offline      # 540 passed / 0 failed / 2 ignored（EXIT=0，90 个测试二进制/文档测试项汇总；上一次全量也是 540/0/2）
cargo clippy --workspace --all-targets --offline -- -D warnings   # 通过（EXIT=0）
cargo run -p just-app -- --self-check # OK（theme=dark sidebar=expanded review=collapsed settings=closed workspace=unselected；window=1280x820 min=960x600）
```

- 说明：完整测试跑出现过一次 `just-settings-ui` 既有真实窗口测试 `layout_probe_960x600` 的 GPUI TLS 析构崩溃（`cannot access a Thread Local Storage value during or after destruction`, exit 0xc0000409）；单独重跑与后续全量重跑均通过，属该真实窗口测试的偶发退出竞态，本次未改该测试（不在本票 UI 改动范围）。
- 启动检查：始终使用隔离数据目录（`.scratch/ui-data-a` 空库、`.scratch/ui-data-b` 由 `seed_ui_demo` 生成），从未使用真实 `%LOCALAPPDATA%/Just`；测试进程使用唯一名字的 exe 副本 `just-ui24.exe`，不与其它 worktree 的 `just-app.exe` 冲突。
- 截图方式：因 CUA 对该应用的授权请求超时（`APP_ACCESS_TIMED_OUT`，未合成输入），改用自绘场景驱动 + PowerShell DPI-aware `PrintWindow(PW_RENDERFULLCONTENT)` 抓取自己的测试窗口；`.scratch/shoot.ps1`、`.scratch/shots/*` 均为临时文件，未入库。

### 截图逐项（已看）

- 1280×820 暗色：`f-dark-empty`（最终版：标题栏仅品牌标 + 窗口控制）、`b1-dark-titlebar-empty`（无边框标题栏 + 空态）、`b2-dark-chat`、`c-dark-map`（点阵）、`c-dark-map-context`、`c-dark-map-palette`、`b2/c-dark-map-inspector`、`c-dark-review-tasks`（任务板修复后）、`c-dark-review-timeline`（时间线修复后）、`c-dark-settings-{general,appearance,models,prompts,permissions,workflow,other,about}`、`a-modal-new-workspace`、`c-dark-modal-start-workflow`、`c-dark-toast`、`c-dark-error`。
- 960×600 暗色：`e-min-empty`、`e-min-chat`、`e-min-review-tasks`、`e-min-review-timeline`、`e-min-map`、`e-min-map-inspector`、`e-min-map-context`、`e-min-settings-{general,appearance,models,other}`、`e-min-modal-new-workspace`、`e-min-modal-start-workflow`、`e-min-error`、`e-min-toast`。
- 960×600 亮色：`f-min-light-chat`、`f-min-light-map`、`f-min-light-modal-new-workspace`。
- 1280×820 亮色：`d-light-empty`、`d-light-chat`、`d-light-map`、`d-light-review-tasks`、`d-light-review-timeline`、`d-light-settings-{general,appearance,models,other}`、`d-light-modal-new-workspace`。
- 图标：`exe-icon-32.png`（从 exe 提取的 32×32 白底 J）；标题栏/侧栏/空态截图中的像素 J 逐格清晰（18/27/36px，9 的整数倍）。

## 8. 未测 / 已知未修（如实记录）

- **真实鼠标交互**：因 CUA 授权超时，没有用真实指针执行拖拽、双击标题栏、点击最小化/最大化/关闭、hover/focus 视觉采样；已通过 `window_control_area` API 对照 gpui-platform-windows 源码确认命中路径，并用 `WM_NCHITTEST` 实测了窗口边缘缩放（HTTOP/HTLEFT）、`WM_CLOSE` 正常退出。
- **活动 Run 相关**：`协作中 · 输入只读` 浮层、地图运行中只读徽标、暂停/继续/停止按钮、交互/审批等待面板——需要真实 pi 运行或 fake-pi E2E 驱动，本次未启动 pi 进程；代码只做了 `flex_wrap`/`min_h` 的防溢出处理（未目视）。
- **地图诊断条**：校验诊断、插件加载诊断、插件节点类型提示（本次 seed 地图有效、插件正常加载，无诊断内容）。
- **右键菜单二级面板 / 模型/思考强度子菜单**、**命令面板过滤结果/滚动**：仅截了主菜单/默认列表。
- **设置页子模态**（提供商/模型/提示词编辑器、确认模态）只做了代码/文案与层级修改，未逐一截图；通用/外观/模型/提示词/权限/工作流默认项/其他/关于 8 个主分区已截图。
- **工作流运行控制**（启动/暂停/停止/继续）按钮存在时的窄宽度布局未目视；`render_workflow_area` 已保留 `flex_wrap`。
- **侧栏折叠态**、**自绘标题栏在最大化/还原后的图标与贴靠布局**（需真实点击最大化）、**Windows 高对比模式** 未测。
- **真实模型/流式 transcript**：走查使用 `seed_ui_demo` 写入的持久化 transcript（结构真实、由 `just-session` 状态 JSON 读取），并非真实模型输出；真实 pi 运行时未暂存。
- 非 UI 缺陷（只记录、未改）：无。
