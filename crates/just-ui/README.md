# just-ui

Just Agent 的设计系统与 Codex 式静态壳（JA-01 起；JA-22 重做单色主题与过渡辅助）。只做主题 token、Windows 中文字体回退、基础组件与界面骨架；**不读数据、不接后端、不做 IO、不启动子进程**。公共 API 供所有 UI crate 与 just-app 只读使用；JA-22 的变更保持既有字段、默认值与导出兼容。

## 视觉规范（JA-22）

- **默认暗色主调**：`ThemeMode::default() == Dark`，`Theme::default()` 是低亮度中性石墨（`background #0E0E0E`、`sidebar #0A0A0A`、`surface #161616`）。浅色是暖瓷白（`#F8F7F4`）供偏好浅色时使用。
- **强调只用黑白灰及相近中性色**：
  - 暗色 `accent #E6E6E6`（接近白的浅灰）、`accent_hover #F4F4F4`、`accent_foreground #111111`、`accent_soft #2B2B2B`、`focus_ring #DADADA`、`selected #2C2C2C`；
  - 浅色 `accent #2B2B2B`（石墨灰）、`accent_hover #171717`、`accent_foreground #FAFAFA`、`accent_soft #E8E8E5`、`focus_ring #2B2B2B`、`selected #E4E4E1`。
  - 强调色不做彩色光晕/蓝色倾向：测试断言 accent/accent_hover/accent_foreground/accent_soft/focus_ring/selected 的 RGB 通道差 ≤ 0.02，且蓝通道不高于红/绿主导；全部主题 token 不得有蓝偏。
- **危险语义**：`danger` / `danger_soft` 保留为低饱和、中性偏暖的陶土/暖灰（暗色 `#D6B0A8` / `#2E2422`，浅色 `#8B655D` / `#F2E9E5`），只用于真实错误、删除/拒绝等危险操作，不用于普通选中、装饰或强调。测试断言饱和度 ≤ 0.36 且 R≥G≥B，并与 accent 区分。
- **对比度与层级**：主文本 ≥ 7:1、次文本 ≥ 4.5:1、accent 前景 ≥ 3:1（实际暗/浅均 ≥ 13:1）；accent 在 accent_soft 上、主文本在 selected 上、focus_ring 在背景上、danger 在背景上均有测试断言 ≥ 4.5:1 / ≥ 3:1。暗色背景相对亮度 < 0.02，浅色 > 0.80。
- **不做硬编码颜色**：除 `src/theme.rs` 中集中定义的 `rgb(...)` / `rgba(...)` token 外，七个 UI crate 的源码、examples、tests 不含 raw `rgb/rgba/hsla/hsb/0xRRGGBB` 颜色；组件、状态色与画布绘制都从 `ThemeColors` 语义 token 取色（透明度只使用 token 的 alpha 或 `.opacity(...)`）。

## 主题 token（`theme` 模块）

- `ThemeMode::{Light, Dark}`（`Default = Dark`，`toggle()`、`label_zh()`）。
- `Theme::{light(), dark(), for_mode(mode)}`，包含：
  - `colors: ThemeColors`：`background`、`sidebar`、`surface`、`surface_muted`、`border`、`border_strong`、`text_primary`、`text_secondary`、`text_muted`、单色强调 `accent` / `accent_hover` / `accent_foreground` / `accent_soft`、仅危险使用 `danger` / `danger_soft`、`hover`、`selected`、`input_background`、`overlay`、`focus_ring`。
  - `radii: Radii`（`xs`、`sm`、`md`、`lg`、`xl`、`xxl`、`composer`、`pill`）。
  - `spacing: Spacing`（`xxs` 2、`xs` 4、`sm` 6、`md` 8、`lg` 12、`xl` 16、`xxl` 24、`xxxl` 32）。
  - `typography: TypeScale`（`micro` 12、`xs` 12.5、`sm` 13.5、`base` 14.5、`lg` 16、`xl` 20、`display` 26）；**普通文本最小 12px**，任何 token 都不得低于 12。
  - `TextRole` / `Theme::text_style(role)`（JA-27）：`Display / Title / Heading / BodyStrong / Body / Secondary / Label / Caption` 语义层级，由字号 + 字重 + 字色共同表达；Markdown 渲染与 just-ui 组件共用。
  - `motion: Motion`（保留旧字段/默认值：`fast_ms` 120、`normal_ms` 180、`slow_ms` 260；`fast()/normal()/slow()` 返回 `Duration`；测试断言三者递增且交互常用档 ≤ 200ms）。
- `contrast_ratio(a, b)` 可用于可读性检查。
- `metrics: Metrics`：`icon` 16 / `icon_button` 28 / `control` 32 / `row` 32 / `field` 36 / `top_bar` 48 / `badge` 22。
- **去渐变（JA-27）**：`ThemeColors::canvas_wash()` / `sidebar_wash()` 保留历史名字但只返回与 `background` / `sidebar` 相同的**纯色** `Background`；`background_top` / `sidebar_top` 是静态点缀色而非渐变端点。`just-ui` 源码里禁止任何 `linear_gradient` / `radial_gradient` / `pattern_slash` / `checkerboard` 调用，由 `tests/design_guards.rs` 守护。
- 默认深色；`--theme light` / `Ctrl+Shift+L` 或左下角图标可切浅色。主题颜色切换是同一帧重新取 token（不会白屏闪烁）；页面/菜单的淡入过渡由 `motion` 辅助负责。

## JA-32 增量（状态语义色与可复用控件）

- `ThemeColors` 新增语义状态色 `success` / `warning` / `info` 及对应 `success_soft` / `warning_soft` / `info_soft`（暗/浅各一套，用于子代理运行/完成、时间线状态与提示条）；原有 `danger` 仍只用于真实错误/破坏性操作，强调主调仍为中性黑白灰。
- 新增 `controls` 模块：`NoticeTone { Info, Success, Warning, Danger }`、`info_notice`、`tooltip`、`checkbox`（三态复选框）、`segmented_tabs`、`hover_popover`；以及 `is_activation_key`、`keyboard_action`、`action_button`、`action_button_with_icon`、`action_icon_button`（`role=Button`、`aria_label`、Enter/Space 激活、`focus_visible`、禁用态不可 Tab 且 aria 追加“，不可用”）。供目录视图与宿主设置使用，旧组件外观/行为不变。
- 新增 `session_panel` 纯逻辑（子代理排序/折叠、相对时间/耗时、家目录缩写、主/子面包屑）与 `TaskTimelineView` 的状态色消费；真实窗口键盘测试见 `tests/controls_keyboard.rs`（Tab/Shift+Tab、Enter/Space、禁用跳过与焦点可见）。

## 细微过渡动效（`motion` 模块，JA-22）

`just_ui::motion` 提供共享的克制动效，保持旧 `Motion` 字段与默认值：

- `MotionSpeed::{Fast, Normal, Slow}`：`duration_ms(&Motion)` / `duration(&Motion)`；Fast 120ms 用于选中/提示/菜单，Normal 180ms 用于分区/面板/展开卡，Slow 260ms 保留给更大表面；交互切换优先 Fast/Normal。
- `RevealSpec`：`fade(theme, speed, reduce_motion)` 和 `rise(theme, speed, reduce_motion, offset_y)`；`reduce_motion == true` 返回 `None`，调用方直接渲染最终元素，不挂动画元素、不调度动画帧。`rise` 的位移夹在 0–8px（各视图实际用 2–4px）。
- 曲线统一为 cubic ease-out（`ease_out_cubic` / `RevealSpec::eased`）；纯函数 `opacity_at` / `offset_y_at` / `offset_x_at` 给出初始/中间/最终值（0→1、位移→0），视图 animator 与测试使用同一套函数。
- `RevealSpec::animation()` 使用 GPUI 真实 `Animation::new(duration).with_max_fps(60.0)` 的一次性动画（oneshot），由 GPUI 帧调度器驱动，结束后不再请求重绘；没有新线程、没有常驻 ticker。
- `reveal(id, element, spec)`：`spec` 为 `Some` 时调用 GPUI `AnimationExt::with_animation`，为 `None` 时直接返回最终元素。GPUI 自身也会在 `App::reduce_motion` 开启时跳到终态；各视图的本地 `reduce_motion` 偏好也传入这里，确保本地偏好同样禁用。
- 过渡只动画透明度/小位移/高亮层，不改文档、业务状态、点击回调或持久化；输入/点击不做延迟等待。防止误用：需要重播的动画 key 必须包含 tab/section id 或 transition epoch；普通输入（搜索词逐字输入）不推进 epoch，避免每键重播。
- 各 UI crate 的接入点见各自 README（shell 页/面板；设置分区/搜索高亮/选项；flow Inspector/菜单/提示；聊天展开卡/菜单；catalog tabs/编辑面板；workbench 任务模式/筛选/气泡；computer popover/开关）。

## 图标（`icons` 模块）

- 全部图标来自同一套开源极简图标包 **Lucide**（https://lucide.dev，ISC，https://github.com/lucide-icons/lucide）。
- `icons.rs` 内嵌所用 24×24 `viewBox`、`stroke-width=2`、round cap/join 的 SVG path；统一按 `ICON_SIZE=16` 展示，行内/按钮里的图标用 `.flex_none()` 保持 16px 不被压缩。
- `icons::icon_sized(icon, px(12))`（`ICON_SIZE_SMALL=12`）只用于 16px 复选框内部的勾选符号，其余场景一律 `icons::icon(..)`（16px）。
- 许可全文：`crates/just-ui/LICENSE-LUCIDE.txt`（ISC；部分 Lucide 图标源自 Feather，MIT）。
- 用 `icons::icon(Icon::Plus)` 取 `gpui::Svg`；不要再用文字字符或 emoji 假图标。

## 字体（`fonts` 模块）

- UI 栈：主字体 `Microsoft YaHei UI`，回退 `Microsoft YaHei` → `Segoe UI` → `SimSun`。
- 等宽栈：`Cascadia Mono` → `Consolas` → `Microsoft YaHei UI` → `Courier New`。
- 用法：`div().font(fonts::ui_font())` 或 `.font(fonts::mono_font())`；GPUI 会按字形回退。

## 基础组件（`components` 模块）

全部是纯展示函数（不持有业务状态、不做 IO）；可交互的返回 `Stateful<Div>`，调用方自行链 `.on_click(cx.listener(...))`。组件颜色都取 `ThemeColors`，Primary 使用单色 monochrome accent，Danger 使用低饱和暖 danger。

| 函数 | 说明 |
|---|---|
| `button(theme, id, label, ButtonVariant::{Primary, Secondary, Ghost, Danger})` | 30px 高紧凑按钮（metrics.control） |
| `icon_button(theme, id, Icon)` | 28px 方形图标按钮（Lucide 16px 内嵌图标） |
| `button_with_icon(theme, id, label, Icon, variant)` | 带 Lucide 前导图标的按钮 |
| `text_input(theme, id, placeholder)` | 带占位文本的输入框外壳（静态，真实编辑由后续票接线） |
| `badge(theme, label, BadgeTone::{Neutral, Accent, Danger, Outline})` | 22px 胶囊徽标（12px 文本）；Accent 为单色中性填充，Danger 仅危险 |
| `icon_label(theme, icon, label)` | 16px Lucide 图标 + 文本共用一个 18px 行盒/中线，列表行与元信息复用 |
| `dropdown(theme, id, label)` | 带 Lucide `chevron-down` 的下拉触发器 |
| `dropdown_menu(theme, items)` | 静态下拉菜单面板 |
| `switch(theme, on)` | 开关视觉（调用方持有布尔状态；on 轨道为单色 accent） |
| `modal(theme, title, description, footer)` | 居中模态示例：遮罩 + 面板，footer 放在面板内部；返回可挂 `.on_click` 的 `Stateful<Div>` |
| `toast(theme, message, ToastKind::{Info, Success, Danger})` | Toast 卡片 |
| `context_menu(theme, items)` | 基础右键菜单列表 |
| `scrollbar(theme, thumb_height)` | 细滚动条轨道 + 滑块 |
| `divider(theme)`、`shortcut_chip(theme, keys)` | 细分隔线、快捷键提示 |

## CodexShell（`shell` 模块）

`CodexShell` 是 GPUI 根视图（`impl Render`），由 `just-app` 创建窗口：

```rust,ignore
use just_ui::{CodexShell, ThemeMode};
use just_ui::shell::bind_shell_keys;

bind_shell_keys(cx);
let shell = cx.new(|cx| {
    CodexShell::new(ThemeMode::Dark, cx).with_reduce_motion(false)
});
```

纯状态 `ShellState`（不依赖窗口/GPU，可单测）：

- 字段：`theme`（默认 `Dark`）、`sidebar_open`（默认 true）、`review_open`（默认 false）、`review_tab`（默认 `Session`）、`settings_open`、`settings_section`（默认 `General`）、`modal_open`、`toast`、`hover_tip`（默认 None）。
- 方法：`toggle_sidebar()`、`toggle_review()`、`toggle_theme()`、`open_settings()`、`close_settings()`、`open_modal()`、`dismiss_top_layer()`（Esc：模态 → 设置 → 审阅 → Toast）。
- `ReviewTab::{Session, Review, Files, Timeline, SideChat}`，中文标签依次为 会话 / 审阅 / 文件 / 时间线 / 侧边对话（JA-32 03 调整；任务/上下文不再占右栏标签）。
- `session_panel` 模块提供会话面板纯逻辑：`sort_subagents` / `arrange_subagents`（≤10 全显，>10 默认折叠到前 4 条运行中）、`relative_time_zh` / `elapsed_zh`、`split_home_display`、`breadcrumb` 与 `SessionPanelState`。
- `SettingsSection::{General, Appearance, ModelsProviders, Permissions, SystemPrompt, Skill, Mcp, ComputerUse, Plugins, Shortcuts, About}`，中文标签依次为 通用 / 外观 / 模型与提供商 / 权限 / 系统提示词 / Skill / MCP / 电脑操作 / 插件 / 快捷键 / 关于。

界面结构（全部中文文案，无虚构会话/项目/消息）：

- 左单栏：Just 品牌与折叠、通栏「新对话」+ 搜索、导航 插件 / Skill / MCP / 自动化、项目与聊天的真实空态、底部 设置 / 外观切换 / 模态示例。
- 中央：顶部细栏（标题、工作区路径、提示词预设胶囊、审阅按钮）、消息空态、底部固定大圆角输入框（上排输入占位；下排 +、权限、电脑操作、计划模式、模型 · 思考强度、发送）。
- 右侧 Review 面板默认收起；展开后含 5 个 tabs（会话 / 审阅 / 文件 / 时间线 / 侧边对话），每个 tab 为真实空态；应用内会话页显示环境与子智能体。
- 整窗设置页：左分类导航 + 右侧空态；可返回主壳。
- 通用居中模态示例；Esc 或点击遮罩关闭。
- 快捷键（`bind_shell_keys`）：`Ctrl+B` 收起/展开侧栏；`Ctrl+Shift+L` 切换浅/深色；`Esc` 关闭顶层浮层。

`CodexShell` 提供 `state()`、`set_theme_mode(mode, cx)`、`reduce_motion()`、`set_reduce_motion(bool, cx)` 与 builder `with_reduce_motion(bool)`。外壳过渡：侧栏/Review 面板/主区进入用短淡入（Review 与主区带 2–4px 轻位移）；Review tab 正文、设置分类正文/导航选中、设置页、模态、Toast 与 hover tip 都按 key 淡入；GPUI 全局 reduce-motion 与本地开关都禁用动画并直接显示终态。

## 边界与变更

- 不接真实后端；按钮中的“新对话”“发送”等只显示说明性 Toast，不创建任何数据。
- 不引入 Electron/WebView/Chromium/新线程；只依赖 `gpui 0.3.0`。
- JA-22 只改 UI crates（含本 crate）的 token/渲染/测试/README；不改 just-app 或业务 crate。旧字段与公共函数保持兼容，新增内容均为可选 builder/setter 或 additive helper。

## 测试

`cargo test --offline -p just-ui`（JA-27 实测）：32 个单元测试 + 2 个集成测试（`tests/design_guards.rs`：源码无渐变调用、无硬编码 <12px 字号）+ 0 doc-test，全部通过。单元测试含主题 token/对比度/中性色/表面层次/`washes_are_solid_colors_without_gradients`/字号下限与 TextRole 层级，motion、shell、fonts、icons、components 构造测试。未做真实窗口像素截图断言；`--all-targets` clippy `-D warnings` 通过。
