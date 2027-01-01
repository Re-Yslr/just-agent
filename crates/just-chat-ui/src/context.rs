//! 上下文圆环与上下文面板的纯 UI 视图模型（数据由 JA-31 从后端 `ContextUsage` 映射传入）。
//!
//! 所有数值字段都是 `Option`：拿不到就显示“未知”，绝不填 0 或假百分比。
//! `percent_used` / `cache_hit_rate` / `percent` 均为 `0.0..=1.0` 的比例（不是 0–100）。

use gpui::Rgba;
use just_ui::theme::Theme;

/// 数值精度标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContextPrecision {
    /// 由后端/模型给出精确值。
    Exact,
    /// 估算值。
    Estimated,
    /// 数据不可用。
    Unavailable,
}

impl ContextPrecision {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Exact => "精确",
            Self::Estimated => "估算",
            Self::Unavailable => "不可用",
        }
    }
}

/// 上下文占用分类的归属分组。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContextCategoryKind {
    /// 工具定义。
    Tools,
    /// 上下文（系统提示、注入、技能、用户消息等）。
    Context,
    /// 输出（推理、回答等）。
    Output,
    /// 其他未知分组。
    Other(String),
}

impl ContextCategoryKind {
    /// 从后端/宿主给的原始 kind 字符串归一；未知值保留原文。
    pub fn parse(raw: &str) -> Self {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "tools" | "tool" | "tool_definitions" | "工具" | "工具定义" => Self::Tools,
            "context" | "system" | "system_prompt" | "injection" | "skill" | "skills" | "user" | "上下文"
            | "系统提示" | "注入" | "技能" => Self::Context,
            "output" | "reasoning" | "answer" | "输出" | "推理" | "回答" => Self::Output,
            _ => Self::Other(raw.trim().to_owned()),
        }
    }

    /// 分组中文标题。
    pub fn section_label_zh(&self) -> &str {
        match self {
            Self::Tools => "工具定义",
            Self::Context => "上下文",
            Self::Output => "输出",
            Self::Other(label) if label.is_empty() => "其他",
            Self::Other(label) => label.as_str(),
        }
    }

    /// 所属的二级标签页。
    pub const fn tab(&self) -> ContextPanelTab {
        match self {
            Self::Tools => ContextPanelTab::Tools,
            Self::Context => ContextPanelTab::Context,
            Self::Output => ContextPanelTab::Output,
            Self::Other(_) => ContextPanelTab::All,
        }
    }
}

/// 上下文面板的二级标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ContextPanelTab {
    /// 全部分类（按分组顺序列出）。
    #[default]
    All,
    /// 工具定义。
    Tools,
    /// 上下文（系统提示/注入/技能等）。
    Context,
    /// 输出（推理/回答等）。
    Output,
}

impl ContextPanelTab {
    /// 全部标签页（固定顺序）。
    pub const ALL: [Self; 4] = [Self::All, Self::Tools, Self::Context, Self::Output];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Tools => "工具",
            Self::Context => "上下文",
            Self::Output => "输出",
        }
    }
}

/// 单个上下文占用分类。
#[derive(Debug, Clone, PartialEq)]
pub struct ContextCategoryView {
    /// 归属分组。
    pub kind: ContextCategoryKind,
    /// 分类中文名（如“系统提示”“工具定义”“推理”）。
    pub label: String,
    /// 占用 token；未知为 `None`。
    pub tokens: Option<u64>,
    /// 占上下文窗口比例（0–1）；未知为 `None`。
    pub percent: Option<f32>,
    /// 精度标签。
    pub precision: ContextPrecision,
    /// 附加说明（口径、估算依据、不可用原因）。
    pub note: Option<String>,
}

/// 上下文/用量快照的 UI 视图模型。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContextUsageView {
    /// 已用上下文 token。
    pub context_tokens: Option<u64>,
    /// 上下文窗口总 token。
    pub context_window: Option<u64>,
    /// 剩余上下文 token。
    pub remaining_tokens: Option<u64>,
    /// 已用比例（0–1）。
    pub percent_used: Option<f32>,
    /// 累计输入 token。
    pub input_tokens: Option<u64>,
    /// 累计输出 token。
    pub output_tokens: Option<u64>,
    /// 缓存读取 token。
    pub cache_read_tokens: Option<u64>,
    /// 缓存写入 token。
    pub cache_write_tokens: Option<u64>,
    /// 缓存命中率（0–1）。
    pub cache_hit_rate: Option<f32>,
    /// 已进行轮次。
    pub rounds: Option<u64>,
    /// 已进行步数。
    pub steps: Option<u64>,
    /// 每秒生成速度。
    pub tokens_per_second: Option<f32>,
    /// 分类占用列表。
    pub categories: Vec<ContextCategoryView>,
}

impl ContextUsageView {
    /// 是否有任何可用数据（否则圆环显示灰色空心与“未知”）。
    pub fn has_data(&self) -> bool {
        self.context_tokens.is_some()
            || self.context_window.is_some()
            || self.remaining_tokens.is_some()
            || self.percent_used.is_some()
            || self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.cache_read_tokens.is_some()
            || self.cache_write_tokens.is_some()
            || self.cache_hit_rate.is_some()
            || self.rounds.is_some()
            || self.steps.is_some()
            || self.tokens_per_second.is_some()
            || !self.categories.is_empty()
    }

    /// 有效已用比例（0–1）：优先 `percent_used`，否则由已用/窗口推导，均无则 `None`。
    pub fn resolved_percent(&self) -> Option<f32> {
        if let Some(percent) = self.percent_used.filter(|value| value.is_finite()) {
            return Some(percent.clamp(0.0, 1.0));
        }
        let used = self.context_tokens?;
        let window = self.context_window?;
        if window == 0 {
            return None;
        }
        Some((used as f32 / window as f32).clamp(0.0, 1.0))
    }

    /// 有效剩余上下文：优先 `remaining_tokens`，否则由窗口 − 已用推导，均无则 `None`。
    pub fn resolved_remaining(&self) -> Option<u64> {
        if let Some(remaining) = self.remaining_tokens {
            return Some(remaining);
        }
        let used = self.context_tokens?;
        let window = self.context_window?;
        Some(window.saturating_sub(used))
    }

    /// 累计 token 总消耗 = 输入 + 输出（任一未知则未知，不拿 0 顶替）。
    pub fn total_tokens(&self) -> Option<u64> {
        let input = self.input_tokens?;
        let output = self.output_tokens?;
        Some(input.saturating_add(output))
    }

    /// 圆环等级：未知=空态，<80% 中性，≥80% 警示（使用 danger 语义 token）。
    pub fn ring_level(&self) -> RingLevel {
        match self.resolved_percent() {
            None => RingLevel::Empty,
            Some(percent) if percent >= 0.8 => RingLevel::Warning,
            Some(_) => RingLevel::Normal,
        }
    }

    /// 顶部摘要行（已用 / 窗口 / 剩余 / 比例）。
    pub fn summary_rows(&self) -> Vec<(&'static str, String)> {
        vec![
            ("已用", format_token_count(self.context_tokens)),
            ("上下文窗口", format_token_count(self.context_window)),
            ("剩余", format_token_count(self.resolved_remaining())),
            ("已用比例", format_percent(self.resolved_percent())),
        ]
    }

    /// 底部指标行（缓存、轮次、步数、总消耗、速度）。未知一律“未知”。
    pub fn metric_rows(&self) -> Vec<(&'static str, String)> {
        vec![
            ("缓存命中", format_percent(self.cache_hit_rate)),
            ("缓存读取", format_token_count(self.cache_read_tokens)),
            ("缓存写入", format_token_count(self.cache_write_tokens)),
            ("轮次", format_count(self.rounds)),
            ("步数", format_count(self.steps)),
            ("token 总消耗", format_token_count(self.total_tokens())),
            ("输入", format_token_count(self.input_tokens)),
            ("输出", format_token_count(self.output_tokens)),
            ("每秒速度", format_rate(self.tokens_per_second)),
        ]
    }

    /// 按二级标签过滤分类；`All` 按 工具/上下文/输出/其他 的顺序稳定排列。
    pub fn categories_for(&self, tab: ContextPanelTab) -> Vec<&ContextCategoryView> {
        let mut iter: Vec<&ContextCategoryView> = self
            .categories
            .iter()
            .filter(|category| tab == ContextPanelTab::All || category.kind.tab() == tab)
            .collect();
        if tab == ContextPanelTab::All {
            let rank = |kind: &ContextCategoryKind| match kind {
                ContextCategoryKind::Tools => 0,
                ContextCategoryKind::Context => 1,
                ContextCategoryKind::Output => 2,
                ContextCategoryKind::Other(_) => 3,
            };
            iter.sort_by_key(|category| rank(&category.kind));
        }
        iter
    }

    /// 某个分类的有效占比：优先自身 percent，否则 tokens / 窗口。
    pub fn category_percent(&self, category: &ContextCategoryView) -> Option<f32> {
        if let Some(percent) = category.percent.filter(|value| value.is_finite()) {
            return Some(percent.clamp(0.0, 1.0));
        }
        let tokens = category.tokens?;
        let window = self.context_window?;
        if window == 0 {
            return None;
        }
        Some((tokens as f32 / window as f32).clamp(0.0, 1.0))
    }

    /// 圆环渲染数据（含纯色 SVG）。
    pub fn ring_view(&self, theme: &Theme) -> ContextRingView {
        let percent = self.resolved_percent();
        let level = self.ring_level();
        let svg = ring_svg(percent, level, theme);
        let label = match (self.context_tokens, self.context_window, percent) {
            (Some(used), Some(window), Some(percent)) => format!(
                "上下文已用 {} / {} tokens（{:.0}%）",
                group_thousands(used),
                group_thousands(window),
                percent * 100.0
            ),
            (_, _, Some(percent)) => format!("上下文已用 {:.0}%", percent * 100.0),
            _ => "上下文用量未知".to_owned(),
        };
        ContextRingView { percent, level, svg, label }
    }
}

/// 圆环等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingLevel {
    /// 无数据：灰色空心圆。
    Empty,
    /// < 80%：中性灰。
    Normal,
    /// ≥ 80%：警示（danger 语义色）。
    Warning,
}

/// 圆环渲染数据。
#[derive(Debug, Clone, PartialEq)]
pub struct ContextRingView {
    /// 有效比例（0–1）。
    pub percent: Option<f32>,
    /// 等级。
    pub level: RingLevel,
    /// 纯色 SVG 文档（无渐变）。
    pub svg: String,
    /// 无障碍/悬浮标签。
    pub label: String,
}

/// 千分位整数。
pub fn group_thousands(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (index, ch) in raw.chars().enumerate() {
        if index > 0 && (raw.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// token 数量显示；`None` 显示“未知”。
pub fn format_token_count(value: Option<u64>) -> String {
    match value {
        Some(value) => format!("{} tokens", group_thousands(value)),
        None => "未知".to_owned(),
    }
}

/// 计数显示；`None` 显示“未知”。
pub fn format_count(value: Option<u64>) -> String {
    match value {
        Some(value) => group_thousands(value),
        None => "未知".to_owned(),
    }
}

/// 比例显示（输入 0–1）；`None` 或非有限值显示“未知”。
pub fn format_percent(value: Option<f32>) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) => format!("{:.1}%", value.clamp(0.0, 1.0) * 100.0),
        None => "未知".to_owned(),
    }
}

/// 速度显示；`None` 显示“未知”。
pub fn format_rate(value: Option<f32>) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) => format!("{value:.1} tokens/s"),
        None => "未知".to_owned(),
    }
}

/// `Rgba` → `#RRGGBB`（SVG 纯色用）。
pub fn rgba_hex(color: Rgba) -> String {
    let to_byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", to_byte(color.r), to_byte(color.g), to_byte(color.b))
}

/// 圆环进度颜色：随占用率从强调色平滑过渡到警示红（≥80% 直接使用 danger）。
pub fn ring_fill_color(percent: Option<f32>, level: RingLevel, theme: &Theme) -> Rgba {
    match level {
        RingLevel::Warning => theme.colors.danger,
        RingLevel::Empty => theme.colors.text_muted,
        RingLevel::Normal => {
            let p = percent.unwrap_or(0.0).clamp(0.0, 1.0);
            let t = (p / 0.8).clamp(0.0, 1.0);
            let eased = t * t * (3.0 - 2.0 * t);
            mix_color(theme.colors.accent, theme.colors.danger, eased)
        }
    }
}

fn mix_color(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let k = t.clamp(0.0, 1.0);
    let mix = |a: f32, b: f32| a + (b - a) * k;
    Rgba { r: mix(from.r, to.r), g: mix(from.g, to.g), b: mix(from.b, to.b), a: mix(from.a, to.a) }
}

/// 底环路径（外圆与内圆反向绕行，非零/奇偶填充规则下都形成圆环镂空）。
const RING_TRACK_PATH: &str = "M 12 2 A 10 10 0 1 1 12 22 A 10 10 0 1 1 12 2 Z M 12 5.6 A 6.4 6.4 0 1 0 12 18.4 A 6.4 6.4 0 1 0 12 5.6 Z";

/// 按占比计算进度扇形路径；无数据或占比为 0 时返回 `None`。
fn ring_progress_path(percent: f32) -> Option<String> {
    let percent = percent.clamp(0.0, 1.0);
    if percent <= 0.0 {
        return None;
    }
    if percent >= 0.999 {
        return Some(RING_TRACK_PATH.to_owned());
    }
    // 极小占比也至少画出一段可见扇形，避免 1% 看起来像空环。
    let sweep = (percent * std::f32::consts::TAU).max(0.24);
    let start = -std::f32::consts::FRAC_PI_2;
    let end = start + sweep;
    let (cx, cy) = (12.0_f32, 12.0_f32);
    let (ro, ri) = (10.0_f32, 6.4_f32);
    let ox1 = cx + ro * start.cos();
    let oy1 = cy + ro * start.sin();
    let ox2 = cx + ro * end.cos();
    let oy2 = cy + ro * end.sin();
    let ix1 = cx + ri * start.cos();
    let iy1 = cy + ri * start.sin();
    let ix2 = cx + ri * end.cos();
    let iy2 = cy + ri * end.sin();
    let large = if sweep > std::f32::consts::PI { 1 } else { 0 };
    Some(format!(
        "M {ox1:.2} {oy1:.2} A {ro} {ro} 0 {large} 1 {ox2:.2} {oy2:.2} L {ix2:.2} {iy2:.2} A {ri} {ri} 0 {large} 0 {ix1:.2} {iy1:.2} Z"
    ))
}

fn ring_document(body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" aria-hidden=\"true\">{body}</svg>"
    )
}

/// GPUI 的 `Svg` 元素会把文档栅格化成单色 alpha 掩模，再用元素的 `text_color` 整体着色，
/// 因此底环与进度弧必须拆成两个独立 SVG，各自设置颜色（`currentColor` 仅占位）。
pub fn ring_track_svg() -> String {
    ring_document(&format!("<path fill=\"currentColor\" d=\"{RING_TRACK_PATH}\"/>"))
}

/// 只包含进度扇形的 SVG；无数据或占比为 0 时返回 `None`（只显示底环）。
pub fn ring_progress_svg(percent: Option<f32>) -> Option<String> {
    let percent = percent.filter(|value| value.is_finite()).map(|value| value.clamp(0.0, 1.0))?;
    let d = ring_progress_path(percent)?;
    Some(ring_document(&format!("<path fill=\"currentColor\" d=\"{d}\"/>")))
}

/// 生成纯色圆环 SVG（无渐变）：使用填充的圆环/扇形路径（不依赖描边渲染）。
///
/// 未知比例只画灰色轨道；有数据时按占用率从强调色过渡到越满越红。
/// 视图渲染请使用 [`ring_track_svg`] + [`ring_progress_svg`]（GPUI 需要分色着色）。
pub fn ring_svg(percent: Option<f32>, level: RingLevel, theme: &Theme) -> String {
    // 轨道用可辨识的中性填充；有数据时再叠加高对比占比扇形。
    let track = rgba_hex(theme.colors.text_muted);
    let mut body = format!("<path fill-rule=\"evenodd\" fill=\"{track}\" d=\"{RING_TRACK_PATH}\"/>");
    if let Some(percent) = percent.filter(|value| value.is_finite()) {
        let percent = percent.clamp(0.0, 1.0);
        let fill = rgba_hex(ring_fill_color(Some(percent), level, theme));
        if let Some(d) = ring_progress_path(percent) {
            body.push_str(&format!("<path fill-rule=\"evenodd\" fill=\"{fill}\" d=\"{d}\"/>"));
        }
    }
    ring_document(&body)
}
