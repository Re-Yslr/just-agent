# JA-27 验收记录 — 设计系统收口（去渐变 / 圆角图标 / 字号统一）与 GFM Markdown 内核

- 分支：`ticket/27-design-markdown`；工作树：`D:/Project/just tree/27-design-markdown`；基线：`1a52d15`。
- 允许路径：`crates/just-ui/**`、`crates/just-markdown/**`（新建）、`crates/just-app/assets/**`、`crates/just-app/build.rs`（未改）、`docs/acceptance/27-design-markdown.md`。未改 `just-app/src/**`、其它 crate、根 `Cargo.toml`、`Cargo.lock`、`README`。
- 提交：最终 commit 见分支 HEAD 与交付回报；`Cargo.lock` 因新建 workspace crate 在本地被 cargo 重写，提交前已还原且未 stage/commit（由 lead 管理）。

## 1. 交付文件

| 路径 | 改动 |
|---|---|
| `crates/just-ui/src/theme.rs` | 去渐变：删除 `linear_color_stop/linear_gradient` 导入与渐变实现；`canvas_wash()/sidebar_wash()` 改返回纯色 `Background`；`background_top/sidebar_top` 改为静态点缀色文档；`typography.micro` 11.5→12.0；`Metrics.badge` 20→22；新增 `TextRole`、`TextStyle`、`Theme::text_style()`；主题测试更新/新增 |
| `crates/just-ui/src/components.rs` | 文本样式走 `TextRole`；新增 `icon_label()`；按钮/图标按钮/徽标/芯片/菜单统一行盒（`line_height` 18/16）与 `.flex_none()` 图标；徽标 22px；重复 `.rounded` 清理；新增全组件双主题构造测试 |
| `crates/just-ui/src/icons.rs` | 保留全部已有 `Icon` variant 与名字/路径；新增 `icon_sized()`、`ICON_SIZE_SMALL=12`；`icon()` 仍为 16px |
| `crates/just-ui/src/shell.rs` | 标题/正文/说明改用 `Theme::text_style(TextRole)`；图标 `.flex_none()` 对齐；节标签用 Caption；去掉一个未用变量 |
| `crates/just-ui/src/brand.rs` | 新增 `TILE_RADIUS_RATIO = 0.23`；`tile()` 圆角由 0.28 改为 0.23（与图标资源一致）；像素 J 仍按 9×9 整数格绘制不重采样 |
| `crates/just-ui/tests/design_guards.rs`（新） | 源码守卫：just-ui `src/` 无渐变/图案绘制调用、无硬编码 `text_size(px(<12))` |
| `crates/just-ui/README.md` | 更新字号/指标/徽标/icon_sized/icon_label/去渐变说明与 JA-27 实测测试数字 |
| `crates/just-app/assets/generate_icons.py` | 圆角方形遮罩（半径 = 23% 边长，4×4 超采样抗锯齿，只降 alpha 不填色）、9 帧 ICO 每帧套遮罩、内置 `verify_assets()` 校验（`--verify-only` 可只校验） |
| `crates/just-app/assets/just-icon-256.png` / `just-icon.ico` | 重新生成：圆角外轮廓、角全透明、中心完整、ico 9 个尺寸齐全 |
| `crates/just-app/assets/just-mark-256.png` | 重新生成：透明底标记同样套圆角遮罩；透明像素不强行填色（校验透明像素 43,577 个） |
| `crates/just-app/assets/brand_pixels.rs` | 重新生成后内容未变（27 cells，`git status` 无变化） |
| `crates/just-markdown/**`（新） | `Cargo.toml`、`src/lib.rs`、`src/ast.rs`、`src/parser.rs`、`src/render.rs`、`tests/{blocks,inlines,robustness,render_contract}.rs` |

`crates/just-app/build.rs` 未修改：资源 id 仍为 1，仅 `rerun-if-changed=assets/just-icon.ico`，新 ICO 生成后 build script 自动重跑并成功生成 `.res`。

## 2. 全局去渐变（just-ui）

- `ThemeColors::canvas_wash()` 现在就是 `Background::from(self.background)`，`sidebar_wash()` 是 `Background::from(self.sidebar)`；保留历史方法名以避免外部 UI crate 编译失败（其它 crate 并不调用，仓库内调用只有 theme.rs 自身与测试）。
- 删除了 `linear_color_stop` / `linear_gradient` 导入及唯一的两处渐变调用；`background_top` / `sidebar_top` 字段保留（`just-app/src/app.rs:4109` 的静态空态圆形仍用 `background_top`），语义改为“静态点缀纯色”，不参与任何渐变。
- 静态层次继续用 `background/sidebar/surface/elevated/surface_muted/border` 纯色 + 现有 `shadow_*`；组件与 shell 没有任何渐变按钮/遮罩/背景。
- 测试：`washes_are_subtle_and_static` 改为 `washes_are_solid_colors_without_gradients`，断言 `canvas_wash() == Background::from(background)`、`sidebar_wash() == Background::from(sidebar)`、非透明、静态点缀亮度差 < 0.02（运行期类型级证明不是渐变）。
- 源码守卫（`tests/design_guards.rs`）：扫描 `crates/just-ui/src/**/*.rs` 去注释后的代码，禁止 `linear_gradient`、`radial_gradient`、`linear_color_stop`、`radial_color_stop`、`linear_color_interpolation`、`gradient_colors`、`pattern_slash`、`checkerboard`；同时禁止硬编码 `text_size(px(<12))`。
- `rg` 实测：`grep -rnE 'gradient|linear_gradient|radial' crates/just-ui/src` 命中 **7 行**，全部在 `theme.rs` 的文档注释（43/47/91/97）与测试名/断言注释（620/624/641），**没有** `linear_gradient(`、`radial_gradient(` 或任何渐变调用；`crates/` 下 just-ui 以外 `gradient|_wash(|canvas_wash|sidebar_wash` **0 命中**。

## 3. 字号 / 层级 / 图标对齐

### 3.1 字号 token（`crates/just-ui/src/theme.rs`）

| token | 旧值 | 新值 |
|---|---|---|
| micro | 11.5 | **12.0** |
| xs | 12.5 | 12.5 |
| sm | 13.5 | 13.5 |
| base | 14.5 | 14.5 |
| lg | 16.0 | 16.0 |
| xl | 20.0 | 20.0 |
| display | 26.0 | 26.0 |

- 所有普通文本 token ≥ 12px（`ordinary_type_never_goes_below_twelve_pixels` 断言，`micro == px(12.0)`）；其它 UI crate 里现有 `theme.typography.micro` 调用自动从 11.5 升到 12.0。
- “徽标数字更小”的例外本票**未使用**：全仓库 just-ui 组件最小文本就是 12px，不存在 11px 文本。
- `TextRole` / `Theme::text_style(role)` 新增：`Display / Title / Heading / BodyStrong / Body / Secondary / Label / Caption`，测试 `text_roles_build_a_readable_hierarchy_in_both_modes` 断言每档 ≥12px、字号有序、字重区分标题/标签与正文、颜色区分 primary/secondary/muted。

| role | size | weight | color |
|---|---|---|---|
| Display | 26 | MEDIUM | text_primary |
| Title | 20 | SEMIBOLD | text_primary |
| Heading | 16 | SEMIBOLD | text_primary |
| BodyStrong | 14.5 | MEDIUM | text_primary |
| Body | 14.5 | NORMAL | text_primary |
| Secondary | 13.5 | NORMAL | text_secondary |
| Label | 13.5 | MEDIUM | text_primary |
| Caption | 12.5 | NORMAL | text_muted |

### 3.2 组件与图标对齐

- 按钮 / 带图标按钮 / 图标按钮 / 徽标 / 快捷键芯片：统一 `line_height`（18px 文本行盒、徽标/芯片 16px），`items_center` 垂直居中，图标 `.flex_none()` 保证 16px 不被挤压；`Icon` 仍由 `icons::icon()` 按 `ICON_SIZE=16` 展示。
- 新增 `components::icon_label(theme, icon, label)`：16px 图标 + 文本共用一个 18px 行盒，列表行/元信息复用；`shell` 的侧栏导航、设置导航、顶部工作区路径、Review 标题图标已加 `.flex_none()` 并走语义行样式。
- `icons::icon_sized(icon, size)` 仅用于 16px 任务复选框里的 12px `Check` 勾（`ICON_SIZE_SMALL`），不改变基础 16px 规则；已有 `Icon` variant（Bell/Pin/Archive/GitFork/Target/Gauge/History/Undo2/Paperclip/Terminal/Brain/Wrench/RefreshCw/MoreHorizontal/Download/FolderOpen/Check/ChevronRight 等）全部保留原名。
- 暗/亮主题均由仅用语义 token 的组件构造测试覆盖（`every_public_component_builds_in_both_themes`）；无彩色/动效改动。

## 4. 应用图标圆角与资源验证

`generate_icons.py` 流程：读只读源 `Just.png`（白底 9×9）与 `Just-a.png`（透明底 9×9）→ 最近邻放大（不模糊像素 J）→ 圆角方形遮罩（`CORNER_RADIUS_RATIO = 0.23`，4×4 超采样覆盖率，只乘 alpha；源 alpha=0 的像素保持透明、不填色）→ 写 PNG/ICO → `verify_assets()` 解码回读校验。ICO <64px 用 32bpp BMP 帧（含 AND mask），≥64px 用 PNG 压缩帧。

重跑：`python crates/just-app/assets/generate_icons.py`（本机 Python 3.14 / Pillow 13.0.0）；仅校验：加 `--verify-only`。

实测输出（`--verify-only`，与生成后校验一致）：

```
just-icon-256.png 256x256 corners=[0, 0, 0, 0] corner_clear=17px center_alpha=255 opaque_inner=16384
just-mark-256.png 256x256 corners=[0, 0, 0, 0] corner_clear=28px opaque_inner=6959 transparent_px=43577
just-icon.ico[16]  corners=[0, 0, 0, 0] corner_clear=1px  center_alpha=255
just-icon.ico[20]  corners=[0, 0, 0, 0] corner_clear=1px  center_alpha=255
just-icon.ico[24]  corners=[0, 0, 0, 0] corner_clear=1px  center_alpha=255
just-icon.ico[32]  corners=[0, 0, 0, 0] corner_clear=2px  center_alpha=255
just-icon.ico[40]  corners=[0, 0, 0, 0] corner_clear=2px  center_alpha=255
just-icon.ico[48]  corners=[0, 0, 0, 0] corner_clear=3px  center_alpha=255
just-icon.ico[64]  corners=[0, 0, 0, 0] corner_clear=4px  center_alpha=255
just-icon.ico[128] corners=[0, 0, 0, 0] corner_clear=8px  center_alpha=255
just-icon.ico[256] corners=[0, 0, 0, 0] corner_clear=17px center_alpha=255
just-icon.ico frames=9 sizes=[16, 20, 24, 32, 40, 48, 64, 128, 256]
```

说明：`corner_clear` 是从每个角沿对角线向内连续 alpha==0 的像素数；`just-mark-256.png` 的中心 alpha 为 0 是因为源图 J 的中空处本来就透明（透明底图不强行填色），其“主体完整”由中央区域不透明像素 `opaque_inner=6959` 验证；`just-icon-256.png` 中心 alpha=255、中央 128×128 区域 16,384 个像素全部 alpha=255。ICO 每个尺寸 4 个角像素 alpha 均为 0（小尺寸 1px，大尺寸最多 17px 对角线透明）。

资源大小：`just-icon-256.png` 2,167 B、`just-icon.ico` 29,876 B、`just-mark-256.png` 862 B、`brand_pixels.rs` 1,767 B（27 cells，内容与基线一致）。

`cargo build --offline -p just-app`：**成功**（`Finished dev profile`，`target/debug/just-app.exe` 36,575,232 B；仅出现 just-plugin-host/just-platform-win/just-pi 三个无关 crate 既有的 manifest `[lints]` 警告）；build script 用 `rc.exe` 从新 ICO 生成 `target/debug/build/just-app/<hash>/out/just-app-icon.res`（30,216 B）并链接，没有 “rc.exe not found / icon skipped” 警告。

应用内：`brand::tile` 圆角比例统一为 0.23（测试断言在 0.22–0.24 区间），`brand::mark` 仍按 9×9 像素格整数倍绘制，不重采样像素 J。

## 5. `just-markdown` 公共 API

新 crate `crates/just-markdown`（workspace `crates/*` 自动加入）：仅依赖 `gpui.workspace = true`（0.3.0，已在锁中）与 `just-ui` path 依赖；**没有新增任何外部 crate/版本**。`#![forbid(unsafe_code)]`。

### 5.1 AST（`just_markdown::ast`，`pub use` 于 crate 根）

```rust
pub struct MarkdownDocument { pub blocks: Vec<Block> }
impl MarkdownDocument {
    pub fn is_empty(&self) -> bool;
    pub fn to_plain_text(&self) -> String; // 扁平纯文本（保留所有可见文字与代码/换行）
}

pub enum Block {
    Heading { level: u8, inlines: Vec<Inline> },                      // level 1..=6
    Paragraph { inlines: Vec<Inline> },
    List { ordered: bool, start: u64, items: Vec<ListItem> },
    TaskList { items: Vec<TaskItem> },                               // 全为任务项的无序列表
    CodeBlock { language: Option<String>, code: String },
    Quote { blocks: Vec<Block> },
    Table { alignments: Vec<Alignment>, headers: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    Rule,
}
pub struct ListItem { pub checked: Option<bool>, pub blocks: Vec<Block> }
pub struct TaskItem { pub checked: bool, pub blocks: Vec<Block> }

pub enum Alignment { None, Left, Center, Right }
impl Alignment { pub fn from_delimiter_cell(cell: &str) -> Option<Self>; }

pub enum Inline {
    Text(String), Code(String),
    Bold(Vec<Inline>), Italic(Vec<Inline>), BoldItalic(Vec<Inline>), Strikethrough(Vec<Inline>),
    Link { inlines: Vec<Inline>, url: String, title: Option<String> },
    Image { alt: String, url: String, title: Option<String> },
    SoftBreak, HardBreak,
}
impl Inline { pub fn plain_text(&self) -> String; }
```

### 5.2 解析（`just_markdown::parser`，`pub use` 于 crate 根）

```rust
pub fn parse(source: &str) -> MarkdownDocument;
pub fn parse_inlines(text: &str) -> Vec<Inline>;
```

- 纯函数、无 GPUI 依赖、全 `owned` AST；任何输入不 panic、不丢可见内容。
- 块嵌套（引用/列表项）与行内嵌套（强调/删除/链接）各有 32 层深度上限；超过后降级为字面段落/字面文本，避免恶意输入栈溢出（测试含 2000 字符的 `[`、`*`、`>`、`- ` 重复）。
- 行尾 CRLF/CR 统一成 LF；段落内软换行产出 `SoftBreak`，行尾 ≥2 空格或 `\` 产出 `HardBreak`。
- 表格：表头行需含 `|`、分隔行单元格数一致且每格为 `:?-+:?`（`:---`/`:---:`/`---:`/`---`），`\|` 在任意单元格（包括行内代码）都是字面 `|`；每行按表头列数补齐/截断。
- 围栏代码：``` 或 ~~~，≥3 个字符，闭合围栏需 ≥ 开头长度且只含字符+空白；未闭合时在输入结束处收尾（流式安全）；info 第一个词为 `language`；反引号 info 含反引号不算围栏；缩进代码块（4 空格）可选支持。
- 未知语法（`::: note`、Setext 下划线、引用式链接、脚注等）降级为段落/字面文本，绝不 panic、不丢字符。
- HTML/脚本：不解析、不执行；`<script>…`、`<img onerror=…>`、`<svg/onload=…>` 等全部以原文字面文本保留（`tests/robustness.rs` 逐字符断言）。
- 图片：解析为 `Inline::Image`，永不发起网络请求；渲染层降级为 `[图片：alt]` 文本/链接。
- 链接 URL 原样存于 AST；是否可点击由渲染层 `is_safe_url`（仅 `http://`/`https://`/`mailto:`）判定。

### 5.3 GPUI 渲染（`just_markdown::render`，`pub use` 于 crate 根）

```rust
pub type CopyCodeCallback = std::rc::Rc<dyn Fn(&str, &mut gpui::Window, &mut gpui::App)>;
pub type LinkClickCallback = std::rc::Rc<dyn Fn(&str, &mut gpui::Window, &mut gpui::App)>;

#[derive(Clone, Default)]
pub struct MarkdownOptions {
    pub id_prefix: String,                       // 交互元素 id 前缀（默认空 → "just-md"）
    pub on_copy_code: Option<CopyCodeCallback>,  // Some 才渲染每个代码块的“复制”按钮
    pub on_link_click: Option<LinkClickCallback>,// Some 才把安全链接变成可点击
}
impl MarkdownOptions {
    pub fn new() -> Self;
    pub fn with_id_prefix(mut self, prefix: impl Into<String>) -> Self;
    pub fn on_copy_code(mut self, callback: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self;
    pub fn on_link_click(mut self, callback: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self;
}

pub fn render_markdown(doc: &MarkdownDocument, theme: &Theme, options: &MarkdownOptions) -> gpui::AnyElement;
pub fn render_blocks(blocks: &[Block], theme: &Theme, options: &MarkdownOptions) -> gpui::AnyElement;
pub fn render_source(source: &str, theme: &Theme, options: &MarkdownOptions) -> gpui::AnyElement; // parse + render
pub fn is_safe_url(url: &str) -> bool;
pub fn heading_style(theme: &Theme, level: u8) -> just_ui::theme::TextStyle;
pub fn code_text_size(theme: &Theme) -> gpui::Pixels;
pub fn inline_code_text_size(theme: &Theme) -> gpui::Pixels;
```

渲染层约定：

- 只用 `just_ui::theme` 语义 token（源码无 `rgb/rgba/hsla/0xRRGGBB` 字面量）；正文 `typography.base` 14.5px，行内代码 12.5px，代码块 13.5px，caption/语言标签 12.5px，最小 12px 以上；标题 1–6 级为 20/16/14.5/13.5/13.5/12.5px，字重 SEMIBOLD/MEDIUM，h5/h6 用 text_secondary。
- 行内：`Text` 每段独立 `div`（字号/字重/斜体/删除线/下划线/颜色显式设置）；`Code` 用 `surface_muted` 底 + `border` 边 + `radii.xs` + `fonts::mono_font()`；`SoftBreak`/`HardBreak` 生成 `w_full` 的 0px/2px 零内容占位强制换行（标题/链接内降级为空格）；`Link` 可点击时用 `id`+`cursor_pointer`+`hover` 背景，调用 `on_link_click(url, window, cx)`，无回调时是 `text_secondary` 静默下划线文本（不冒称可点）；不安全 scheme 只显示文字；`Image` → `[图片：alt]`（安全 URL 且有链接回调时可点）。
- 列表：`List` 每项一行 `flex items_start`（标记列右对齐、内容列 `flex_1 min_w_0`），无序 `•`、有序 `start + index` 编号，嵌套列表由 item blocks 递归自然缩进；`TaskList`/带 `checked` 的项画 16px 复选框（选中为 `accent` 填充 + 12px `Check` 图标）。
- 引用：左侧 2px `border_strong` 竖线 + `pl` 缩进，内部按块递归渲染，正文颜色转 `text_secondary`。
- 表格：`w_full min_w_0` 的圆角边框容器，行用 `flex`、每列 `flex_1 min_w_0` 等宽列，单元格 `px/py` + 非末列 `border_r_1`、表头 `surface_muted` + SEMIBOLD；列对齐映射为 `justify_start/center/end` 并透传到文本行；长内容在单元格内换行（`min_w_0`），小窗口不会撑破布局。
- 代码块：圆角卡片 `surface_muted` 底 + `border`；头部左语言标签（无语言显示 `text`），仅当 `on_copy_code.is_some()` 时右侧渲染“复制”按钮（`Icon::Copy` 12px + 12.5px 文本），点击以该代码块原始 `code` 字符串调用回调；代码区等宽字体、真实 `\n` 保留、`whitespace_normal` 换行。
- 空文档/空 blocks 返回空列容器，不 panic。
- 流式：每次 `parse` 全量重新解析（O(n)），未闭合围栏/未完成强调/未完成表格都能稳定降级，无 panic；建议逐帧调用方按需节流/平滑（JA-28 负责）。

## 6. JA-28 接入示例

`just-chat-ui/Cargo.toml` 增加 path 依赖（由 JA-28 提交；`Cargo.lock` 由 lead 更新）：

```toml
just-markdown = { path = "../just-markdown" }
```

在 `ChatView` 的助手正文渲染处（示意，`entry_id` 用当前消息/条目 id，`theme: &Theme`）：

```rust
use gpui::{App, ClipboardItem, Window};
use just_markdown::{parse, render_markdown, MarkdownOptions};
use just_ui::theme::Theme;

let doc = parse(&text);
let options = MarkdownOptions::new()
    .with_id_prefix(format!("chat-msg-{entry_id}"))
    .on_copy_code(|code, _window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
    })
    .on_link_click(|url, _window, cx| {
        // 用你的事件/宿主打开链接；不要直接静默不处理。示意：
        // cx.emit(ChatViewEvent::OpenExternalLink { url: url.to_string() });
        // 若 ChatViewEvent 没有该变体，JA-28 可自行增加，或在回调外 capture WeakEntity<ChatView> 后
        // 在 App 上 entity.update(cx, |this, cx| cx.emit(...))。
        let _ = (url, cx);
    });
let body: gpui::AnyElement = render_markdown(&doc, &theme, &options);
```

- 复制按钮回调签名是 `Fn(&str, &mut Window, &mut App)`（在真实 GPUI 点击处理器内运行，`App::write_to_clipboard` 可用；`ClipboardItem` 从 `gpui` 导入，与现有 `input.rs` 用法一致）。
- 每个屏幕上的文档要传唯一 `id_prefix`（建议 `msg-{id}`），否则多个文档的复制/链接元素 id 会重复；不传时默认前缀为 `just-md`。
- 不传 `on_copy_code` 时不渲染复制按钮（不会出现“假按钮”）；不传 `on_link_click` 时链接为静默下划线文本；`javascript:`/`data:`/`file:`/相对路径链接永不点击。
- 流式：保持你现有的思考/工具卡/错误/流式状态逻辑，只把原先按代码块切分的助手正文换成 `render_markdown(&parse(text), …)`（或 `render_source`）；每次文本更新重新 parse + render 即可，未闭合 ``` 时尾部保持代码块。

## 7. 验证记录（实际命令与输出）

| 检查 | 命令 | 实测结果 |
|---|---|---|
| just-ui 测试 | `cargo test --offline -p just-ui` | 单元 32 passed；集成 `tests/design_guards.rs` 2 passed；doc-test 0 → **34 passed, 0 failed** |
| just-markdown 测试 | `cargo test --offline -p just-markdown` | `blocks` 21 + `inlines` 11 + `render_contract` 8 + `robustness` 9 + doc-tests 2 passed/2 ignored → **51 passed, 0 failed, 2 ignored**（ignored 是需要窗口的 API 示例代码块） |
| clippy | `cargo clippy --offline --all-targets -p just-ui -p just-markdown -- -D warnings` | exit 0，`Finished dev`；两 crate 无 warning/error（仅工作区内其它无关 crate 的既有 manifest `[lints]` 提示） |
| fmt | `cargo fmt --all -- --check` | exit 0，无 diff（`cargo fmt --all` 只改到 just-ui / just-markdown 内本票文件） |
| just-app 构建 | `cargo build --offline -p just-app` | `Finished dev profile`；`target/debug/just-app.exe` 36,575,232 B；新 ICO → `build/just-app/<hash>/out/just-app-icon.res` 30,216 B 已链接 |
| 图标校验 | `python crates/just-app/assets/generate_icons.py --verify-only` | 见 §4：PNG 2 张 + ICO 9 帧全部通过（角 alpha=0、中心/中央区域不透明、尺寸与帧数正确） |
| 渐变扫描 | `grep -rnE 'gradient|linear_gradient|radial' crates/just-ui/src`；以及全 `crates/` 排除 just-ui 的 `gradient|_wash(|canvas_wash|sidebar_wash` | just-ui 仅 7 行注释/测试名（无调用）；其它 crate **0 命中** |
| 像素 J 表 | `git status --short crates/just-ui/src/brand_pixels.rs` | 无变化（27 cells） |

## 8. 未测项与已知限制

1. **无真实窗口/像素级渲染验证**：GPUI 的 `test-support` 需要 `proptest`/`postage`/`futures-concurrency` 等不在 `Cargo.lock` 的 crate，本票禁止引入新外部依赖，故不能启用 `#[gpui::test]` 窗口测试。渲染层以真实调用 `render_markdown`/`render_blocks`/`render_source` 构造完整元素树（`tests/render_contract.rs`，双主题、含回调/静态两种 options、空/流式/恶意输入） + 纯函数契约测试覆盖；真实字体回退、换行/基线、960×600 宽度下表格局促/换行、复制按钮 hover 样式尚未肉眼/截图确认，需 JA-28/应用集成后实测。
2. **回调未在单测里真正触发**：`on_copy_code` / `on_link_click` 需要 `&mut Window`/`&mut App` 才能执行；测试只验证回调被保存、闭包签名可编译、元素树可构造。真实剪贴板/事件行为待 JA-28 接真实窗口验证。
3. **Markdown 是 GFM 取向的实用子集，不是 100% CommonMark**：未支持 Setext 标题（`文本\n---` 解析为段落 + 分隔线）、引用式链接 `[a][b]`、脚注、HTML 块解析（HTML 一律字面文本，按安全要求）；强调采用启发式定界符匹配（优先等长闭合、`~~` 仅恰好两个 `~`、下划线不在词内开启），极端嵌套组合可能按字面保留而非 CommonMark 精确结果；缩进代码块/段落中断规则为简化版（4 空格行会中断段落并成代码块）；表格按 GFM 在空行或其它块开始时结束，紧跟表格的普通文本行会成为单格行。
4. **无语法高亮**：代码块只显示语言标签与等宽字体；未做逐 token 着色（避免硬编码彩色）。
5. **图片不加载**：仅降级为 `[图片：alt]` 文本/链接；不显示缩略图（按 ticket 不发起网络请求）。
6. **表格等宽列**：每列 `flex_1` 等宽而非按内容自适应；超长无空格 token 的断行行为未在真窗口验证（代码文字设为 `whitespace_normal`，正文默认换行）。
7. **其它 UI crate 未逐组件审字号/图标**：本票允许路径仅 just-ui 等，`just-chat-ui`/`just-workbench-ui`/`just-flow-ui` 等大量 `theme.typography.micro` 调用因 micro=12.0 自动满足 ≥12px，但其图标对齐/装饰性微文案未在本次范围内改动。
8. **未运行应用做主题切换/截图**；仅 `cargo build -p just-app` 编译与资源嵌入验证。
9. `Cargo.lock` 由 cargo 在本地为新建 `just-markdown` 更新，已还原不提交（lead 管理锁）。

## 9. JA-28 / JA-31 接线注意点

- JA-28：按 §6 增加 `just-markdown` path 依赖；`id_prefix` 用消息/条目 id；复制回调直接 `cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()))`；链接回调请发出自己的事件或走宿主打开逻辑（不要静默丢弃）；流式每帧 `parse`+`render_markdown` 即可，平滑节奏由 JA-28 的流式队列负责。
- JA-28：表格在 960 宽度下按等宽列 + `min_w_0` 换行，若实测仍偏窄可在 ChatView 侧用 `ScrollHandle` 包一层横向滚动（just-markdown 不内置滚动，避免嵌套滚动冲突）。
- JA-31：`just-app` 无需为 just-ui 改动接线（`canvas_wash/sidebar_wash` 返回类型未变、`background_top` 字段保留）；如需在应用里直接渲染模型输出，同样使用 `just_markdown::render_markdown` + 唯一 `id_prefix`；主题从 `Theme::for_mode` 取，浅/深色均适用。
- JA-31：`just-ui` 所有字号 token ≥12px，任何新增视图请优先用 `Theme::text_style(TextRole::*)`；不要再引入 `gradient`/`linear_gradient`（`tests/design_guards.rs` 会失败）。
- Lead：合并时请让 `Cargo.lock` 随 `just-markdown` 新 crate 一并更新（本分支未提交锁文件），并确认 `just-chat-ui` 的 path 依赖进来后可 `--offline` 构建；`docs/acceptance/27-design-markdown.md` 为本票验收依据。
