//! 时间线视图：按轮次分组的时间轴、状态色、全部/错误/文件筛选与折叠展开；
//! JA-28 起每个活动行都可展开查看真实详情，并支持 `with_default_expanded(bool)` 偏好。

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, Render, Rgba, Window, div, px};
use just_ui::components::{self, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};
use just_workbench::{
    TimelineActivity, TimelineEntry, TimelineFilter, TimelinePhase, TimelineStatus, filter_timeline,
};

/// 时间线活动在 UI 侧的类别（由真实 `TimelineEntry.phase/tool_name/title` 推导，不改后端类型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineActivityKindUi {
    /// 思考 / 推理。
    Thinking,
    /// 子智能体。
    Subagent,
    /// 上下文压缩。
    Compaction,
    /// 编辑文件。
    Edit,
    /// 读取文件。
    Read,
    /// 写入文件。
    Write,
    /// 一般工具调用。
    ToolCall,
    /// shell 命令。
    ShellCommand,
    /// 上下文注入。
    ContextInjection,
    /// 使用技能。
    Skill,
    /// 操作电脑。
    ComputerUse,
    /// 文件改动（未细分到读写）。
    FileChange,
    /// 用户消息。
    UserMessage,
    /// 助手消息。
    AssistantMessage,
    /// 错误。
    Error,
    /// 轮次分组。
    Turn,
    /// 未知/其他。
    Other,
}

impl TimelineActivityKindUi {
    /// 中文类别标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Thinking => "思考",
            Self::Subagent => "子智能体",
            Self::Compaction => "压缩",
            Self::Edit => "编辑",
            Self::Read => "读取",
            Self::Write => "写入",
            Self::ToolCall => "工具调用",
            Self::ShellCommand => "shell 命令",
            Self::ContextInjection => "上下文注入",
            Self::Skill => "使用技能",
            Self::ComputerUse => "操作电脑",
            Self::FileChange => "文件改动",
            Self::UserMessage => "用户",
            Self::AssistantMessage => "助手",
            Self::Error => "错误",
            Self::Turn => "轮次",
            Self::Other => "活动",
        }
    }
}

fn bare_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    lower.rsplit(['.', ':', '/']).next().unwrap_or(lower.as_str()).to_owned()
}

/// 由 `TimelineEntry` 的真实字段推导 UI 活动类别（纯函数，可单测）。
pub fn activity_kind_for(entry: &TimelineEntry) -> TimelineActivityKindUi {
    // JA-25 起后端投影直接给出活动类别；优先用它，避免消息正文里的关键词被误判成压缩/技能等。
    if let Some(activity) = entry.activity {
        return match activity {
            TimelineActivity::UserMessage => TimelineActivityKindUi::UserMessage,
            TimelineActivity::AssistantMessage => TimelineActivityKindUi::AssistantMessage,
            TimelineActivity::Thinking => TimelineActivityKindUi::Thinking,
            TimelineActivity::Edit => TimelineActivityKindUi::Edit,
            TimelineActivity::Read => TimelineActivityKindUi::Read,
            TimelineActivity::Write => TimelineActivityKindUi::Write,
            TimelineActivity::Shell => TimelineActivityKindUi::ShellCommand,
            TimelineActivity::Subagent => TimelineActivityKindUi::Subagent,
            TimelineActivity::Compaction => TimelineActivityKindUi::Compaction,
            TimelineActivity::ToolCall => TimelineActivityKindUi::ToolCall,
            TimelineActivity::Skill => TimelineActivityKindUi::Skill,
            TimelineActivity::ContextInjection => TimelineActivityKindUi::ContextInjection,
            TimelineActivity::ComputerUse => TimelineActivityKindUi::ComputerUse,
            TimelineActivity::FileChange => TimelineActivityKindUi::FileChange,
            TimelineActivity::Error => TimelineActivityKindUi::Error,
            TimelineActivity::Turn => TimelineActivityKindUi::Turn,
        };
    }
    let tool = entry.tool_name.as_deref().map(bare_name).unwrap_or_default();
    let title = entry.title.trim().to_ascii_lowercase();
    let has = |keyword: &str| tool.contains(keyword) || title.contains(keyword);
    let is_message = matches!(
        entry.phase,
        TimelinePhase::UserMessage | TimelinePhase::AssistantMessage | TimelinePhase::Turn
    );
    let special = if is_message {
        None
    } else if has("compact") || title.contains("压缩") {
        Some(TimelineActivityKindUi::Compaction)
    } else if tool.starts_with("subagent")
        || tool == "task"
        || tool.contains("sub_agent")
        || title.contains("子智能体")
        || title.contains("子代理")
    {
        Some(TimelineActivityKindUi::Subagent)
    } else if has("skill") || title.contains("技能") {
        Some(TimelineActivityKindUi::Skill)
    } else if tool.starts_with("computer")
        || tool.contains("screenshot")
        || tool.contains("screen_click")
        || tool.contains("click")
        || tool.contains("mouse")
        || tool.contains("keyboard")
        || tool == "desktop"
        || title.contains("操作电脑")
        || title.contains("电脑操作")
    {
        Some(TimelineActivityKindUi::ComputerUse)
    } else if tool.contains("context_inject")
        || tool.starts_with("inject")
        || tool == "context"
        || title.contains("上下文注入")
    {
        Some(TimelineActivityKindUi::ContextInjection)
    } else {
        None
    };
    if let Some(kind) = special {
        return kind;
    }
    match entry.phase {
        TimelinePhase::Turn => TimelineActivityKindUi::Turn,
        TimelinePhase::UserMessage => TimelineActivityKindUi::UserMessage,
        TimelinePhase::AssistantMessage => TimelineActivityKindUi::AssistantMessage,
        TimelinePhase::Thinking => TimelineActivityKindUi::Thinking,
        TimelinePhase::Error => TimelineActivityKindUi::Error,
        TimelinePhase::Compaction => TimelineActivityKindUi::Compaction,
        TimelinePhase::ContextInjection => TimelineActivityKindUi::ContextInjection,
        TimelinePhase::Skill => TimelineActivityKindUi::Skill,
        TimelinePhase::FileChange | TimelinePhase::ToolCall => match tool.as_str() {
            "edit" | "edit_file" | "patch" | "apply_patch" | "str_replace" | "multiedit" | "replace" => {
                TimelineActivityKindUi::Edit
            }
            "write" | "write_file" | "create_file" | "save_file" | "create" => TimelineActivityKindUi::Write,
            "read" | "read_file" | "view" | "cat" | "stat" => TimelineActivityKindUi::Read,
            "bash" | "shell" | "sh" | "powershell" | "pwsh" | "exec" | "execute" | "run" | "run_command"
            | "terminal" | "run_shell" => TimelineActivityKindUi::ShellCommand,
            _ => {
                if entry.phase == TimelinePhase::FileChange {
                    TimelineActivityKindUi::FileChange
                } else if entry.tool_name.is_some() {
                    TimelineActivityKindUi::ToolCall
                } else {
                    TimelineActivityKindUi::Other
                }
            }
        },
    }
}

/// 展开详情的真实字段行（只输出后端实际提供的值，未知字段不伪造）。
pub fn activity_detail_rows(entry: &TimelineEntry) -> Vec<(&'static str, String)> {
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    rows.push(("类别", activity_kind_for(entry).label_zh().to_owned()));
    rows.push(("状态", entry.status.label_zh().to_owned()));
    let clock = |timestamp_ms: i64| {
        if timestamp_ms > 0 { format_clock(timestamp_ms) } else { "未知".to_owned() }
    };
    rows.push(("开始", clock(entry.started_at)));
    if let Some(ended) = entry.ended_at {
        rows.push(("结束", clock(ended)));
    }
    if let Some(ms) = duration_label(entry) {
        rows.push(("耗时", ms.trim_start_matches("耗时 ").to_owned()));
    }
    if let Some(tool) = entry.tool_name.as_deref().filter(|tool| !tool.trim().is_empty()) {
        rows.push(("工具", tool.to_owned()));
    }
    if let Some(summary) = entry.tool_summary.as_deref().filter(|text| !text.trim().is_empty()) {
        let key = if activity_kind_for(entry) == TimelineActivityKindUi::ShellCommand {
            "命令 / 摘要"
        } else {
            "摘要 / 参数"
        };
        rows.push((key, summary.to_owned()));
    }
    if let Some(path) = entry.file_path.as_deref().filter(|path| !path.trim().is_empty()) {
        rows.push(("文件", path.to_owned()));
    }
    if let Some(error) = entry.error.as_deref().filter(|error| !error.trim().is_empty()) {
        rows.push(("错误", error.to_owned()));
    }
    if let Some(counts) = entry.counts {
        rows.push((
            "子项",
            format!(
                "{} 项 · 工具 {} · 文件 {} · 错误 {}",
                counts.total, counts.tools, counts.files, counts.errors
            ),
        ));
    }
    rows
}

/// 把 UTC 毫秒格式化为 `HH:MM:SS`（仅用于展示时间点，不做时区换算）。
pub fn format_clock(timestamp_ms: i64) -> String {
    let total_seconds = timestamp_ms.div_euclid(1000);
    let hours = total_seconds.div_euclid(3600).rem_euclid(24);
    let minutes = total_seconds.div_euclid(60).rem_euclid(60);
    let seconds = total_seconds.rem_euclid(60);
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// 可嵌入右侧「时间线」tab 的 GPUI 视图。
///
/// 投影后的 `TimelineEntry` 由宿主推入；视图只做筛选与折叠的纯 UI 状态，不访问数据库、
/// 不保存消息全文。默认（`Timeline::new`）轮次展开、思考块折叠；通过 `with_default_expanded`
/// 可让全部活动行默认展开或默认收起，每个活动行都可以点击切换并查看详情。
pub struct Timeline {
    entries: Vec<TimelineEntry>,
    filter: TimelineFilter,
    collapsed: HashSet<String>,
    known_ids: HashSet<String>,
    default_expanded: Option<bool>,
    theme: ThemeMode,
    reduce_motion: bool,
    transition_epoch: u64,
}

impl Timeline {
    /// 用投影条目创建时间线（默认筛选全部、深色主题；轮次展开、思考折叠）。
    pub fn new(entries: Vec<TimelineEntry>) -> Self {
        let mut timeline = Self {
            entries,
            filter: TimelineFilter::All,
            collapsed: HashSet::new(),
            known_ids: HashSet::new(),
            default_expanded: None,
            theme: ThemeMode::default(),
            reduce_motion: false,
            transition_epoch: 0,
        };
        timeline.sync_collapsed_defaults();
        timeline
    }

    /// 设置主题。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// Disable or enable short filter/fold transitions (defaults to enabled).
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    /// 设置默认展开/收起偏好：`true` 全部默认展开；`false` 全部默认收起（每个活动行仍可点击展开）。
    /// 设置后会对当前条目应用一次默认值；之后的用户手动切换仍保留。
    pub fn with_default_expanded(mut self, expanded: bool) -> Self {
        self.set_default_expanded(expanded);
        self
    }

    /// 运行时切换默认展开/收起偏好，并应用到当前全部条目。
    pub fn set_default_expanded(&mut self, expanded: bool) {
        self.default_expanded = Some(expanded);
        if expanded {
            if !self.collapsed.is_empty() {
                self.bump_transition();
            }
            self.collapsed.clear();
        } else {
            let mut ids = Vec::new();
            collect_ids(&self.entries, &mut ids);
            if ids.iter().any(|id| !self.collapsed.contains(id)) {
                self.bump_transition();
            }
            self.collapsed.extend(ids);
        }
    }

    /// 当前默认展开/收起偏好（`None` 表示沿用历史默认：轮次展开、思考折叠）。
    pub fn default_expanded(&self) -> Option<bool> {
        self.default_expanded
    }

    /// Whether short local transitions are enabled.
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// Monotonic key for filter/fold transition replay.
    pub fn transition_epoch(&self) -> u64 {
        self.transition_epoch
    }

    /// Short eased reveal used by the view; `None` when reduce_motion is on.
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.theme), speed, self.reduce_motion, rise_px)
    }

    fn bump_transition(&mut self) {
        self.transition_epoch = self.transition_epoch.wrapping_add(1);
    }

    /// 当前条目。
    pub fn entries(&self) -> &[TimelineEntry] {
        &self.entries
    }

    /// 当前筛选。
    pub fn filter(&self) -> TimelineFilter {
        self.filter
    }

    /// 当前主题模式。
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// 替换条目并保留已有折叠选择；新出现的条目按默认偏好（历史默认：思考折叠、其余展开）。
    pub fn set_entries(&mut self, entries: Vec<TimelineEntry>) {
        if entries.len() != self.entries.len() {
            self.bump_transition();
        }
        self.entries = entries;
        self.sync_collapsed_defaults();
    }

    /// 更新主题并重绘。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// 设置筛选并返回新筛选。
    pub fn set_filter(&mut self, filter: TimelineFilter) -> TimelineFilter {
        if self.filter != filter {
            self.bump_transition();
        }
        self.filter = filter;
        filter
    }

    /// 按当前筛选返回剪枝后的副本。
    pub fn filtered_entries(&self) -> Vec<TimelineEntry> {
        filter_timeline(&self.entries, self.filter)
    }

    /// 切换某个条目的折叠状态，返回切换后的状态（true 表示已折叠）。任意活动行/轮次都可切换。
    pub fn toggle_collapsed(&mut self, entry_id: &str) -> bool {
        self.bump_transition();
        if self.collapsed.remove(entry_id) {
            false
        } else {
            self.collapsed.insert(entry_id.to_owned());
            true
        }
    }

    /// 条目当前是否折叠。
    pub fn is_collapsed(&self, entry_id: &str) -> bool {
        self.collapsed.contains(entry_id)
    }

    /// 折叠全部轮次与活动行。
    pub fn collapse_all(&mut self) {
        let mut ids = Vec::new();
        collect_ids(&self.entries, &mut ids);
        if ids.iter().any(|id| !self.collapsed.contains(id)) {
            self.bump_transition();
        }
        self.collapsed.extend(ids);
    }

    /// 展开全部。
    pub fn expand_all(&mut self) {
        if !self.collapsed.is_empty() {
            self.bump_transition();
        }
        self.collapsed.clear();
    }

    fn sync_collapsed_defaults(&mut self) {
        let mut current_ids = HashSet::new();
        let mut default_collapsed = Vec::new();
        collect_defaults(&self.entries, self.default_expanded, &mut current_ids, &mut default_collapsed);
        for id in default_collapsed {
            if !self.known_ids.contains(&id) {
                self.collapsed.insert(id);
            }
        }
        self.collapsed.retain(|id| current_ids.contains(id));
        self.known_ids = current_ids;
    }

    fn render_status_pill(&self, theme: &Theme, entry: &TimelineEntry) -> Div {
        let (fg, bg, border) = timeline_status_palette(theme, entry.status);
        div()
            .flex()
            .items_center()
            .h(theme.metrics.badge)
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .text_size(theme.typography.xs)
            .font(fonts::ui_font())
            .child(entry.status.label_zh())
    }

    fn render_detail_block(&self, theme: &Theme, entry: &TimelineEntry) -> Div {
        let c = theme.colors;
        let rows = activity_detail_rows(entry);
        let mut block = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .mt(theme.spacing.xs)
            .pt(theme.spacing.sm)
            .border_t_1()
            .border_color(c.border);
        for (label, value) in rows {
            let value_color = if label == "错误" { c.danger } else { c.text_secondary };
            let mono = matches!(label, "工具" | "文件" | "命令 / 摘要" | "摘要 / 参数" | "错误");
            let mut value_el = div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(theme.typography.xs)
                .text_color(value_color)
                .child(value);
            if mono {
                value_el = value_el.font(fonts::mono_font());
            }
            block = block.child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(
                        div()
                            .flex_none()
                            .w(px(76.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child(label.to_owned()),
                    )
                    .child(value_el),
            );
        }
        block
    }

    fn render_leaf(
        &self,
        entry: &TimelineEntry,
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let collapsed = self.is_collapsed(&entry.id);
        let is_thinking = entry.phase == TimelinePhase::Thinking;
        let kind = activity_kind_for(entry);
        let title =
            if is_thinking && collapsed { entry.phase.label_zh().to_owned() } else { entry.title.clone() };
        let (icon, icon_color) = activity_icon(theme, kind, entry.status);
        let toggle_id = entry.id.clone();
        let mut summary_row = div().flex().items_center().gap(theme.spacing.xs).w_full();
        summary_row = summary_row
            .child(
                div()
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(kind.label_zh()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child(format_clock(entry.started_at)),
            )
            .child(div().flex_1());
        summary_row = summary_row.child(self.render_status_pill(theme, entry)).child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(theme.spacing.xxs)
                .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(if collapsed {
                    "展开"
                } else {
                    "收起"
                }))
                .child(
                    icons::icon(if collapsed { Icon::ChevronRight } else { Icon::ChevronDown })
                        .text_color(c.text_muted),
                ),
        );
        let mut row = div()
            .id(format!("timeline-entry-{}", entry.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .p(theme.spacing.sm)
            .ml(px(depth as f32 * 14.0))
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .hover(move |style| style.bg(c.hover))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(div().mt(px(2.0)).child(icons::icon(icon).text_color(icon_color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(theme.spacing.xxs)
                            .child(summary_row)
                            .child(
                                div()
                                    .w_full()
                                    .line_clamp(2)
                                    .text_color(c.text_primary)
                                    .text_size(theme.typography.sm)
                                    .child(title),
                            )
                            .when(!collapsed, |column| {
                                let has_summary = entry
                                    .tool_summary
                                    .as_deref()
                                    .is_some_and(|summary| !summary.trim().is_empty());
                                if has_summary {
                                    column.child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .text_color(c.text_muted)
                                            .text_size(theme.typography.xs)
                                            .child(entry.tool_summary.clone().unwrap_or_default()),
                                    )
                                } else {
                                    column
                                }
                            }),
                    ),
            );
        if !collapsed {
            let detail = self.render_detail_block(theme, entry);
            row = row.child(motion::reveal(
                format!("timeline-entry-detail-{}-{}", entry.id, self.transition_epoch),
                detail,
                self.reveal_spec(MotionSpeed::Fast, 2.0),
            ));
        }
        row = row.on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_collapsed(&toggle_id);
            cx.notify();
        }));
        row.into_any_element()
    }

    fn render_turn(
        &self,
        entry: &TimelineEntry,
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let collapsed = self.is_collapsed(&entry.id);
        let toggle_id = entry.id.clone();
        let counts_text = entry.counts.map_or_else(String::new, |counts| {
            format!(
                "{} 项 · 工具 {} · 文件 {} · 错误 {}",
                counts.total, counts.tools, counts.files, counts.errors
            )
        });
        let header = div()
            .id(format!("timeline-turn-{}", entry.id))
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.sm)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .hover(move |style| style.bg(c.hover))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .min_w(px(0.0))
                    .flex_1()
                    .child(icons::icon(Icon::Workflow).text_color(c.accent))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(theme.spacing.xxs)
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .line_clamp(2)
                                    .text_color(c.text_primary)
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(entry.title.clone()),
                            )
                            .when(!counts_text.is_empty(), |column| {
                                column.child(
                                    div()
                                        .min_w(px(0.0))
                                        .text_color(c.text_muted)
                                        .text_size(theme.typography.xs)
                                        .child(counts_text),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        div().text_color(c.text_muted).text_size(theme.typography.xs).child(if collapsed {
                            "展开"
                        } else {
                            "收起"
                        }),
                    )
                    .child(self.render_status_pill(theme, entry)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_collapsed(&toggle_id);
                cx.notify();
            }));

        let mut group = div()
            .id(format!("timeline-group-{}", entry.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .ml(px(depth as f32 * 14.0))
            .child(header);
        if !collapsed {
            let mut children = Vec::new();
            for child in &entry.children {
                children.push(self.render_entry(child, depth + 1, theme, cx));
            }
            let children_block = div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .child(div().flex().flex_col().gap(theme.spacing.xs).children(children));
            group = group.child(motion::reveal(
                format!("timeline-turn-children-{}-{}", entry.id, self.transition_epoch),
                children_block,
                self.reveal_spec(MotionSpeed::Normal, 3.0),
            ));
        }
        group.into_any_element()
    }

    fn render_entry(
        &self,
        entry: &TimelineEntry,
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if entry.phase == TimelinePhase::Turn {
            self.render_turn(entry, depth, theme, cx)
        } else {
            self.render_leaf(entry, depth, theme, cx)
        }
    }
}

fn collect_defaults(
    entries: &[TimelineEntry],
    default_expanded: Option<bool>,
    ids: &mut HashSet<String>,
    default_collapsed: &mut Vec<String>,
) {
    for entry in entries {
        ids.insert(entry.id.clone());
        let collapse = match default_expanded {
            Some(true) => false,
            Some(false) => true,
            None => entry.phase == TimelinePhase::Thinking,
        };
        if collapse {
            default_collapsed.push(entry.id.clone());
        }
        collect_defaults(&entry.children, default_expanded, ids, default_collapsed);
    }
}

fn collect_ids(entries: &[TimelineEntry], ids: &mut Vec<String>) {
    for entry in entries {
        ids.push(entry.id.clone());
        collect_ids(&entry.children, ids);
    }
}

fn activity_icon(theme: &Theme, kind: TimelineActivityKindUi, status: TimelineStatus) -> (Icon, Rgba) {
    let c = theme.colors;
    let (icon, color) = match kind {
        TimelineActivityKindUi::Thinking => (Icon::Brain, c.text_secondary),
        TimelineActivityKindUi::Subagent => (Icon::Bot, c.accent),
        TimelineActivityKindUi::Compaction => (Icon::Archive, c.text_secondary),
        TimelineActivityKindUi::Edit => (Icon::SquarePen, c.accent),
        TimelineActivityKindUi::Read => (Icon::FileText, c.text_secondary),
        TimelineActivityKindUi::Write => (Icon::FilePlus, c.accent),
        TimelineActivityKindUi::ToolCall => (Icon::Wrench, c.text_secondary),
        TimelineActivityKindUi::ShellCommand => (Icon::Terminal, c.text_secondary),
        TimelineActivityKindUi::ContextInjection => (Icon::ListTree, c.text_secondary),
        TimelineActivityKindUi::Skill => (Icon::Sparkles, c.accent),
        TimelineActivityKindUi::ComputerUse => (Icon::Monitor, c.text_secondary),
        TimelineActivityKindUi::FileChange => (Icon::FileText, c.accent),
        TimelineActivityKindUi::UserMessage => (Icon::MessageSquare, c.text_secondary),
        TimelineActivityKindUi::AssistantMessage => (Icon::Sparkles, c.accent),
        TimelineActivityKindUi::Error => (Icon::CircleAlert, c.danger),
        TimelineActivityKindUi::Turn => (Icon::Workflow, c.accent),
        TimelineActivityKindUi::Other => (Icon::Info, c.text_secondary),
    };
    match status {
        TimelineStatus::Failed => (icon, c.danger),
        TimelineStatus::Running => (icon, c.accent),
        _ => (icon, color),
    }
}

fn timeline_status_palette(theme: &Theme, status: TimelineStatus) -> (Rgba, Rgba, Rgba) {
    let c = theme.colors;
    match status {
        TimelineStatus::Pending => (c.text_muted, c.surface_muted, c.border),
        TimelineStatus::Running => (c.accent, c.accent_soft, c.accent),
        TimelineStatus::Succeeded => (c.text_primary, c.selected, c.border_strong),
        TimelineStatus::Failed => (c.danger, c.danger_soft, c.danger),
        TimelineStatus::Cancelled => (c.text_secondary, c.surface_muted, c.border_strong),
        TimelineStatus::Info => (c.text_secondary, c.surface_muted, c.border),
    }
}

fn duration_label(entry: &TimelineEntry) -> Option<String> {
    let ended = entry.ended_at?;
    let elapsed = ended.saturating_sub(entry.started_at).max(0);
    if elapsed == 0 {
        None
    } else if elapsed < 1000 {
        Some(format!("耗时 {elapsed} ms"))
    } else {
        Some(format!("耗时 {:.1} s", elapsed as f64 / 1000.0))
    }
}

impl Render for Timeline {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let filtered = filter_timeline(&self.entries, self.filter);

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Workflow).text_color(c.text_secondary))
                    .child(
                        div()
                            .font(fonts::ui_font())
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("时间线"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("每步可展开查看详情"),
                    ),
            )
            .child(div().flex().items_center().gap(theme.spacing.xxs).children(
                TimelineFilter::ALL.into_iter().enumerate().map(|(index, filter)| {
                    let active = self.filter == filter;
                    motion::reveal(
                        format!("timeline-filter-{index}-{}", if active { 1 } else { 0 }),
                        components::button(
                            &theme,
                            format!("timeline-filter-{index}"),
                            filter.label_zh(),
                            if active { ButtonVariant::Primary } else { ButtonVariant::Ghost },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_filter(filter);
                            cx.notify();
                        })),
                        self.reveal_spec(MotionSpeed::Fast, 0.0),
                    )
                }),
            ));

        let body = if filtered.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .py(px(32.0))
                .text_color(c.text_muted)
                .text_size(theme.typography.sm)
                .child(if self.entries.is_empty() {
                    "暂无时间线条目"
                } else {
                    "没有符合当前筛选的条目"
                })
                .into_any_element()
        } else {
            let mut rows = Vec::new();
            for entry in &filtered {
                rows.push(self.render_entry(entry, 0, &theme, cx));
            }
            div().flex().flex_col().gap(theme.spacing.sm).children(rows).into_any_element()
        };

        let body_wrap = div().child(body);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.sm)
            .child(header)
            .child(div().id("timeline-scroll").flex_1().min_h(px(0.0)).overflow_y_scroll().child(
                motion::reveal(
                    (
                        "timeline-body",
                        match self.filter {
                            TimelineFilter::All => 0u64,
                            TimelineFilter::Errors => 1u64,
                            TimelineFilter::Files => 2u64,
                        },
                    ),
                    body_wrap,
                    self.reveal_spec(MotionSpeed::Fast, 0.0),
                ),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_workbench::TimelineCounts;

    fn entry(id: &str, phase: TimelinePhase, title: &str, tool: Option<&str>) -> TimelineEntry {
        TimelineEntry {
            id: id.to_owned(),
            conversation_id: "conv-1".to_owned(),
            phase,
            title: title.to_owned(),
            status: TimelineStatus::Succeeded,
            started_at: 3_600_000,
            ended_at: Some(3_601_250),
            tool_name: tool.map(str::to_owned),
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: None,
            turn: None,
            details: Default::default(),
            expandable: false,
            default_expanded: false,
        }
    }

    fn fixture() -> Vec<TimelineEntry> {
        let mut turn = entry("turn-1", TimelinePhase::Turn, "第 1 轮", None);
        turn.counts = Some(TimelineCounts { total: 11, tools: 8, files: 2, errors: 1 });
        let mut thinking = entry("t-think", TimelinePhase::Thinking, "分析问题", None);
        thinking.status = TimelineStatus::Info;
        thinking.ended_at = None;
        let mut tool = entry("t-tool", TimelinePhase::ToolCall, "调用 my_tool", Some("my_tool"));
        tool.tool_summary = Some("参数摘要".to_owned());
        let mut file = entry("t-file", TimelinePhase::FileChange, "改动 src/lib.rs", Some("edit"));
        file.file_path = Some("src/lib.rs".to_owned());
        let mut error = entry("t-error", TimelinePhase::Error, "命令失败", Some("bash"));
        error.status = TimelineStatus::Failed;
        error.error = Some("exit code 1".to_owned());
        error.tool_summary = Some("cargo test".to_owned());
        turn.children = vec![thinking, tool, file, error];
        vec![turn, entry("u1", TimelinePhase::UserMessage, "用户问题", None)]
    }

    #[test]
    fn activity_kinds_cover_every_required_activity_from_real_fields() {
        let cases = [
            (TimelinePhase::Thinking, None, "思考", TimelineActivityKindUi::Thinking),
            (TimelinePhase::ToolCall, Some("subagent"), "派生子智能体", TimelineActivityKindUi::Subagent),
            (TimelinePhase::ToolCall, Some("compact"), "压缩上下文", TimelineActivityKindUi::Compaction),
            (TimelinePhase::ToolCall, Some("edit"), "编辑文件", TimelineActivityKindUi::Edit),
            (TimelinePhase::ToolCall, Some("read_file"), "读取文件", TimelineActivityKindUi::Read),
            (TimelinePhase::ToolCall, Some("write_file"), "写入文件", TimelineActivityKindUi::Write),
            (TimelinePhase::ToolCall, Some("custom_tool"), "一般调用", TimelineActivityKindUi::ToolCall),
            (TimelinePhase::ToolCall, Some("bash"), "执行命令", TimelineActivityKindUi::ShellCommand),
            (
                TimelinePhase::ToolCall,
                Some("context_inject"),
                "注入",
                TimelineActivityKindUi::ContextInjection,
            ),
            (TimelinePhase::ToolCall, Some("use_skill"), "技能", TimelineActivityKindUi::Skill),
            (TimelinePhase::ToolCall, Some("computer_use"), "点击", TimelineActivityKindUi::ComputerUse),
            (TimelinePhase::FileChange, Some("write"), "写文件", TimelineActivityKindUi::Write),
            (TimelinePhase::FileChange, Some("unknown"), "改动", TimelineActivityKindUi::FileChange),
            (TimelinePhase::UserMessage, None, "用户", TimelineActivityKindUi::UserMessage),
            (TimelinePhase::AssistantMessage, None, "助手", TimelineActivityKindUi::AssistantMessage),
            (TimelinePhase::Error, None, "错误", TimelineActivityKindUi::Error),
            (TimelinePhase::Turn, None, "轮次", TimelineActivityKindUi::Turn),
        ];
        for (phase, tool, title, expected) in cases {
            let item = entry("x", phase, title, tool);
            assert_eq!(activity_kind_for(&item), expected, "phase={phase:?} tool={tool:?} title={title}");
            assert!(!expected.label_zh().is_empty());
        }
        // mcp 风格前缀按最后一段归一。
        let prefixed = entry("x", TimelinePhase::ToolCall, "调用", Some("mcp.fs.read_file"));
        assert_eq!(activity_kind_for(&prefixed), TimelineActivityKindUi::Read);
        // 标题含“压缩”也能识别压缩（后端如通过 title 表达）。
        let compact_title = entry("x", TimelinePhase::Thinking, "上下文压缩完成", None);
        assert_eq!(activity_kind_for(&compact_title), TimelineActivityKindUi::Compaction);
    }

    #[test]
    fn detail_rows_show_real_fields_and_unknowns_stay_absent() {
        let mut item = entry("x", TimelinePhase::ToolCall, "读取", Some("read_file"));
        item.tool_summary = Some("src/lib.rs".to_owned());
        item.file_path = Some("src/lib.rs".to_owned());
        item.error = Some("权限不足".to_owned());
        item.status = TimelineStatus::Failed;
        let rows = activity_detail_rows(&item);
        let get = |key: &str| rows.iter().find(|(label, _)| *label == key).map(|(_, value)| value.clone());
        assert_eq!(get("类别").as_deref(), Some("读取"));
        assert_eq!(get("状态").as_deref(), Some("失败"));
        assert_eq!(get("工具").as_deref(), Some("read_file"));
        assert_eq!(get("摘要 / 参数").as_deref(), Some("src/lib.rs"));
        assert_eq!(get("文件").as_deref(), Some("src/lib.rs"));
        assert_eq!(get("错误").as_deref(), Some("权限不足"));
        assert_eq!(get("耗时").as_deref(), Some("1.2 s"));
        assert_eq!(format_clock(3_600_000), "01:00:00");
        // 无摘要/文件/错误/结束时间时不伪造字段。
        let mut bare = entry("y", TimelinePhase::Thinking, "思考", None);
        bare.ended_at = None;
        let rows = activity_detail_rows(&bare);
        let labels: Vec<&str> = rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, vec!["类别", "状态", "开始"]);
        // shell 摘要标记为命令。
        let mut shell = entry("z", TimelinePhase::ToolCall, "执行", Some("bash"));
        shell.tool_summary = Some("cargo test --offline".to_owned());
        let rows = activity_detail_rows(&shell);
        assert!(rows.iter().any(|(label, value)| *label == "命令 / 摘要" && value == "cargo test --offline"));
    }

    #[test]
    fn default_expanded_preference_controls_new_and_existing_entries() {
        let entries = fixture();
        // 历史默认：轮次展开、思考折叠，其余活动行展开。
        let legacy = Timeline::new(entries.clone());
        assert_eq!(legacy.default_expanded(), None);
        assert!(!legacy.is_collapsed("turn-1"));
        assert!(legacy.is_collapsed("t-think"));
        assert!(!legacy.is_collapsed("t-tool"));
        // 默认收起：全部折叠，但每行仍可单独展开。
        let mut collapsed = Timeline::new(entries.clone()).with_default_expanded(false);
        assert_eq!(collapsed.default_expanded(), Some(false));
        for id in ["turn-1", "t-think", "t-tool", "t-file", "t-error", "u1"] {
            assert!(collapsed.is_collapsed(id), "{id} 默认收起");
        }
        assert!(!collapsed.toggle_collapsed("t-tool"), "点击展开活动行");
        assert!(!collapsed.is_collapsed("t-tool"));
        // 刷新后保留用户展开选择；新条目按默认收起。
        let mut refreshed = entries.clone();
        let mut extra = entry("t-new", TimelinePhase::ToolCall, "新步骤", Some("write_file"));
        extra.started_at = 3_602_000;
        refreshed[0].children.push(extra);
        collapsed.set_entries(refreshed);
        assert!(!collapsed.is_collapsed("t-tool"));
        assert!(collapsed.is_collapsed("t-new"));
        // 默认展开：全部展开（包括思考）；新条目也展开。
        let mut expanded = Timeline::new(entries.clone()).with_default_expanded(true);
        assert_eq!(expanded.default_expanded(), Some(true));
        for id in ["turn-1", "t-think", "t-tool", "t-file", "t-error", "u1"] {
            assert!(!expanded.is_collapsed(id), "{id} 默认展开");
        }
        let mut extra_entries = entries.clone();
        let mut extra2 = entry("t-new-2", TimelinePhase::Thinking, "新思考", None);
        extra2.started_at = 3_603_000;
        extra_entries[0].children.push(extra2);
        expanded.set_entries(extra_entries);
        assert!(!expanded.is_collapsed("t-new-2"));
        // 运行时切换偏好：应用到全部条目；手动折叠仍可覆盖。
        expanded.set_default_expanded(false);
        assert!(expanded.is_collapsed("t-new-2"));
        assert!(expanded.is_collapsed("turn-1"));
        expanded.set_default_expanded(true);
        assert!(!expanded.is_collapsed("turn-1"));
        assert!(!expanded.is_collapsed("t-new-2"));
    }

    #[test]
    fn every_activity_row_toggles_and_filters_still_work() {
        let entries = fixture();
        let mut view = Timeline::new(entries);
        assert_eq!(view.filtered_entries()[0].children.len(), 4);
        view.set_filter(TimelineFilter::Errors);
        let errors = view.filtered_entries();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].children.len(), 1);
        assert_eq!(errors[0].children[0].id, "t-error");
        view.set_filter(TimelineFilter::Files);
        let files = view.filtered_entries();
        assert_eq!(files[0].children[0].id, "t-file");
        view.set_filter(TimelineFilter::All);
        for id in ["turn-1", "t-think", "t-tool", "t-file", "t-error", "u1"] {
            let before = view.is_collapsed(id);
            assert_eq!(view.toggle_collapsed(id), !before);
            assert_eq!(view.is_collapsed(id), !before);
        }
        view.collapse_all();
        assert!(view.is_collapsed("t-tool"));
        view.expand_all();
        assert!(!view.is_collapsed("t-think"));
    }
}
