//! 任务板视图：树形 / 看板两种展示，支持状态色、进度、添加、编辑、状态流转与刷新。

use std::collections::HashSet;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Entity, FontWeight, Render, Rgba, Stateful, Window, div, px, relative};
use just_contracts::{ServiceError, ServiceResult, Task, TaskStatus};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};
use just_workbench::{NewTask, TaskNode, TaskPatch, TaskProgress, build_task_forest, summarize_tasks};

use crate::host::WorkbenchHost;
use crate::text_input::WorkbenchTextInput;

/// 任务板的展示模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskBoardMode {
    /// 按父子关系缩进的树形列表。
    #[default]
    Tree,
    /// 按四种状态分列的看板。
    Board,
}

impl TaskBoardMode {
    /// 中文名称。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Tree => "树形",
            Self::Board => "看板",
        }
    }

    /// 切换到另一种展示模式。
    pub const fn toggled(self) -> Self {
        match self {
            Self::Tree => Self::Board,
            Self::Board => Self::Tree,
        }
    }
}

/// 可嵌入右侧「任务」tab 的 GPUI 视图。
///
/// 视图持有本地任务快照；所有写入经可注入的 `WorkbenchHost`（默认返回 Unavailable），
/// 只有宿主成功后才会更新本地快照。状态流转、标题编辑、添加、删除与刷新都可在无 GPUI
/// 上下文时直接调用纯方法测试。
pub struct TaskBoard {
    conversation_id: String,
    tasks: Vec<Task>,
    nodes: Vec<TaskNode>,
    mode: TaskBoardMode,
    theme: ThemeMode,
    host: Option<Arc<dyn WorkbenchHost>>,
    last_error: Option<String>,
    structure_error: Option<String>,
    editing_task_id: Option<String>,
    input: Option<Entity<WorkbenchTextInput>>,
    reduce_motion: bool,
    transition_epoch: u64,
}

impl TaskBoard {
    /// 用对话 id 与初始任务快照创建任务板（默认树形、深色主题）。
    pub fn new(conversation_id: impl Into<String>, tasks: Vec<Task>) -> Self {
        let mut board = Self {
            conversation_id: conversation_id.into(),
            tasks,
            nodes: Vec::new(),
            mode: TaskBoardMode::default(),
            theme: ThemeMode::default(),
            host: None,
            last_error: None,
            structure_error: None,
            editing_task_id: None,
            input: None,
            reduce_motion: false,
            transition_epoch: 0,
        };
        board.rebuild_nodes();
        board
    }

    /// 设置主题。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// 注入宿主回调。
    pub fn with_host(mut self, host: Arc<dyn WorkbenchHost>) -> Self {
        self.host = Some(host);
        self
    }

    /// 设置初始展示模式。
    pub fn with_mode(mut self, mode: TaskBoardMode) -> Self {
        self.mode = mode;
        self
    }

    /// Disable or enable short mode/edit transitions (defaults to enabled).
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    /// Whether short local transitions are enabled.
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// Monotonic key for mode/edit transition replay.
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

    /// 当前对话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 本地任务快照。
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// 当前森林节点。
    pub fn nodes(&self) -> &[TaskNode] {
        &self.nodes
    }

    /// 当前展示模式。
    pub fn mode(&self) -> TaskBoardMode {
        self.mode
    }

    /// 当前主题模式。
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// 最近一次宿主/输入错误。
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 当前本地任务快照无法构建合法树时的错误（例如宿主推来坏数据）。
    pub fn structure_error(&self) -> Option<&str> {
        self.structure_error.as_deref()
    }

    /// 正在编辑的任务 id。
    pub fn editing_task_id(&self) -> Option<&str> {
        self.editing_task_id.as_deref()
    }

    /// 全部任务的汇总进度。
    pub fn summary(&self) -> TaskProgress {
        summarize_tasks(&self.tasks)
    }

    /// 用宿主推来的权威任务快照替换本地数据并重建树；不触发 GPUI 重绘。
    pub fn set_tasks(&mut self, tasks: Vec<Task>) {
        self.tasks = tasks;
        self.rebuild_nodes();
    }

    /// 更新主题并重绘。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        if let Some(input) = &self.input {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    /// 切换树形/看板。
    pub fn toggle_mode(&mut self) -> TaskBoardMode {
        self.mode = self.mode.toggled();
        self.bump_transition();
        self.mode
    }

    /// 刷新任务：有宿主时重新读取，否则只重建本地树。
    pub fn refresh(&mut self) -> ServiceResult<()> {
        let Some(host) = self.host.clone() else {
            self.rebuild_nodes();
            self.last_error = None;
            return Ok(());
        };
        match host.reload_tasks(&self.conversation_id) {
            Ok(tasks) => {
                self.tasks = tasks;
                self.rebuild_nodes();
                self.last_error = None;
                Ok(())
            }
            Err(error) => self.fail(error),
        }
    }

    /// 用完整的 `NewTask` 新建任务（必须属于当前对话）。
    pub fn add_task(&mut self, draft: NewTask) -> ServiceResult<Task> {
        if draft.conversation_id != self.conversation_id {
            return self.fail(ServiceError::invalid_input("新任务必须属于当前对话"));
        }
        let Some(host) = self.host.clone() else {
            return self.fail(ServiceError::unavailable("未接入工作台宿主：无法创建任务"));
        };
        match host.create_task(&draft) {
            Ok(task) => {
                self.tasks.push(task.clone());
                self.rebuild_nodes();
                self.last_error = None;
                Ok(task)
            }
            Err(error) => self.fail(error),
        }
    }

    /// 用标题新建根任务（输入为空时返回 InvalidInput 并记录错误）。
    pub fn add_task_with_title(&mut self, title: &str, parent_id: Option<&str>) -> ServiceResult<Task> {
        let title = title.trim();
        if title.is_empty() {
            return self.fail(ServiceError::invalid_input("请输入任务标题"));
        }
        let mut draft = NewTask::new(&self.conversation_id, title);
        if let Some(parent_id) = parent_id {
            draft = draft.with_parent(parent_id);
        }
        self.add_task(draft)
    }

    /// 局部更新任务并同步本地快照。
    pub fn update_task(&mut self, task_id: &str, patch: TaskPatch) -> ServiceResult<Task> {
        let Some(host) = self.host.clone() else {
            return self.fail(ServiceError::unavailable("未接入工作台宿主：无法更新任务"));
        };
        match host.update_task(task_id, &patch) {
            Ok(task) => {
                if let Some(existing) = self.tasks.iter_mut().find(|item| item.id == task_id) {
                    *existing = task.clone();
                } else {
                    self.tasks.push(task.clone());
                }
                self.rebuild_nodes();
                self.last_error = None;
                Ok(task)
            }
            Err(error) => self.fail(error),
        }
    }

    /// 设置状态；切到 `Done` 时把 `done` 同步为 `total`，切回 `Pending` 时把 `done` 归零。
    pub fn set_task_status(&mut self, task_id: &str, status: TaskStatus) -> ServiceResult<Task> {
        let Some(task) = self.tasks.iter().find(|item| item.id == task_id).cloned() else {
            return self.fail(ServiceError::not_found(format!("找不到任务 {task_id}")));
        };
        let mut patch = TaskPatch::new().status(status);
        match status {
            TaskStatus::Done => patch = patch.progress(task.total, task.total),
            TaskStatus::Pending => patch = patch.progress(0, task.total),
            TaskStatus::InProgress | TaskStatus::Blocked => {}
        }
        self.update_task(task_id, patch)
    }

    /// 依次流转状态：待办 → 进行中 → 阻塞 → 已完成 → 待办。
    pub fn cycle_status(&mut self, task_id: &str) -> ServiceResult<Task> {
        let Some(task) = self.tasks.iter().find(|item| item.id == task_id) else {
            return self.fail(ServiceError::not_found(format!("找不到任务 {task_id}")));
        };
        let next = match task.status {
            TaskStatus::Pending => TaskStatus::InProgress,
            TaskStatus::InProgress => TaskStatus::Blocked,
            TaskStatus::Blocked => TaskStatus::Done,
            TaskStatus::Done => TaskStatus::Pending,
        };
        self.set_task_status(task_id, next)
    }

    /// 修改任务标题（空白标题被拒绝）。
    pub fn edit_task_title(&mut self, task_id: &str, title: &str) -> ServiceResult<Task> {
        let title = title.trim();
        if title.is_empty() {
            return self.fail(ServiceError::invalid_input("任务标题不能为空"));
        }
        self.update_task(task_id, TaskPatch::new().title(title))
    }

    /// 删除任务并从本地快照移除整棵子树。
    pub fn delete_task(&mut self, task_id: &str) -> ServiceResult<()> {
        let Some(host) = self.host.clone() else {
            return self.fail(ServiceError::unavailable("未接入工作台宿主：无法删除任务"));
        };
        if let Err(error) = host.delete_task(task_id) {
            return self.fail(error);
        }
        let mut removed = HashSet::new();
        removed.insert(task_id.to_owned());
        loop {
            let before = removed.len();
            for task in &self.tasks {
                if let Some(parent) = &task.parent_id {
                    if removed.contains(parent) {
                        removed.insert(task.id.clone());
                    }
                }
            }
            if removed.len() == before {
                break;
            }
        }
        self.tasks.retain(|task| !removed.contains(&task.id));
        if self.editing_task_id.as_ref().is_some_and(|id| removed.contains(id)) {
            self.editing_task_id = None;
        }
        self.rebuild_nodes();
        self.last_error = None;
        Ok(())
    }

    /// 进入标题编辑态；任务不存在时返回 false。
    pub fn begin_edit(&mut self, task_id: &str) -> bool {
        if self.tasks.iter().any(|task| task.id == task_id) {
            if self.editing_task_id.as_deref() != Some(task_id) {
                self.bump_transition();
            }
            self.editing_task_id = Some(task_id.to_owned());
            true
        } else {
            false
        }
    }

    /// 退出标题编辑态。
    pub fn cancel_edit(&mut self) {
        if self.editing_task_id.is_some() {
            self.bump_transition();
        }
        self.editing_task_id = None;
    }

    /// 提交输入框文本：编辑态修改标题，否则新建根任务；成功后退出编辑态。
    pub fn submit_draft(&mut self, text: &str) -> ServiceResult<Task> {
        if let Some(task_id) = self.editing_task_id.clone() {
            let result = self.edit_task_title(&task_id, text);
            if result.is_ok() {
                self.editing_task_id = None;
            }
            result
        } else {
            self.add_task_with_title(text, None)
        }
    }

    fn fail<T>(&mut self, error: ServiceError) -> ServiceResult<T> {
        self.last_error = Some(error.message().to_owned());
        Err(error)
    }

    fn rebuild_nodes(&mut self) {
        match build_task_forest(&self.tasks) {
            Ok(nodes) => {
                self.nodes = nodes;
                self.structure_error = None;
            }
            Err(error) => {
                self.nodes.clear();
                self.structure_error = Some(error.message().to_owned());
            }
        }
    }

    fn ensure_input(&mut self, cx: &mut Context<Self>) -> Entity<WorkbenchTextInput> {
        if self.input.is_none() {
            let theme = self.theme;
            let input = cx.new(|cx| WorkbenchTextInput::new("输入任务标题，使用右侧按钮提交", theme, cx));
            self.input = Some(input);
        }
        self.input.clone().expect("text input was just initialized")
    }

    fn collect_tree_rows(
        &self,
        nodes: &[TaskNode],
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
        rows: &mut Vec<AnyElement>,
    ) {
        for node in nodes {
            rows.push(
                self.render_tree_row(&node.task, Some(node.progress), depth, theme, cx).into_any_element(),
            );
            self.collect_tree_rows(&node.children, depth + 1, theme, cx, rows);
        }
    }

    fn render_tree_row(
        &self,
        task: &Task,
        progress: Option<TaskProgress>,
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let cycle_id = task.id.clone();
        let status_button = status_pill(theme, task.status)
            .id(format!("task-status-{}", task.id))
            .hover(move |style| style.opacity(0.85))
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.cycle_status(&cycle_id);
                cx.notify();
            }));
        let edit_id = task.id.clone();
        let edit_title = task.title.clone();
        // A compact icon keeps the title column wide enough at the 336 px review width;
        // the text-only "编辑" button used to squeeze long Chinese titles to one glyph per line.
        let edit_button = components::icon_button(theme, format!("task-edit-{}", task.id), Icon::FileText)
            .aria_label("编辑任务标题")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.editing_task_id = Some(edit_id.clone());
                if let Some(input) = this.input.clone() {
                    input.update(cx, |input, cx| {
                        input.set_content(edit_title.clone(), window, cx);
                    });
                }
                cx.notify();
            }));

        let progress = progress.unwrap_or_else(|| task_progress(task));
        // Title on its own full-width line (two lines max); status, progress and the note
        // move into a meta column so nothing squeezes the title at narrow widths.
        let mut meta = div()
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .w_full()
            .child(div().flex_none().child(progress_bar(theme, progress.percent, 88.0)))
            .child(
                div()
                    .flex_none()
                    .text_color(c.text_secondary)
                    .text_size(theme.typography.micro)
                    .child(format!("{}%", progress.percent)),
            );
        if !task.note.trim().is_empty() {
            meta = meta.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(c.text_muted)
                    .text_size(theme.typography.micro)
                    .child(task.note.clone()),
            );
        }
        let mut row = div()
            .id(format!("task-tree-row-{}", task.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .min_h(px(38.0))
            .pl(px(depth as f32 * 16.0))
            .pr(theme.spacing.sm)
            .py(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(status_button)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(theme.spacing.xs)
                            .child(
                                div()
                                    .text_color(c.text_primary)
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::MEDIUM)
                                    .line_clamp(2)
                                    .child(task.title.clone()),
                            )
                            .child(meta),
                    )
                    .child(edit_button),
            );
        if task.id == self.editing_task_id.as_deref().unwrap_or("") {
            row = row.bg(c.selected).border_color(c.focus_ring);
        }
        row
    }

    fn render_board_card(&self, task: &Task, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let progress = task_progress(task);
        let cycle_id = task.id.clone();
        let edit_id = task.id.clone();
        let edit_title = task.title.clone();
        let status_button = status_pill(theme, task.status)
            .id(format!("task-card-status-{}", task.id))
            .hover(move |style| style.opacity(0.85))
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.cycle_status(&cycle_id);
                cx.notify();
            }));
        let edit_button =
            components::icon_button(theme, format!("task-card-edit-{}", task.id), Icon::FileText).on_click(
                cx.listener(move |this, _, window, cx| {
                    this.editing_task_id = Some(edit_id.clone());
                    if let Some(input) = this.input.clone() {
                        input.update(cx, |input, cx| {
                            input.set_content(edit_title.clone(), window, cx);
                        });
                    }
                    cx.notify();
                }),
            );

        div()
            .id(format!("task-card-{}", task.id))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if task.id == self.editing_task_id.as_deref().unwrap_or("") {
                c.focus_ring
            } else {
                c.border
            })
            .bg(c.surface)
            .child(
                div()
                    .text_color(c.text_primary)
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .child(task.title.clone()),
            )
            .when(!task.note.trim().is_empty(), |card| {
                card.child(
                    div().text_color(c.text_muted).text_size(theme.typography.micro).child(task.note.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(progress_bar(theme, progress.percent, 88.0))
                    .child(
                        div()
                            .text_color(c.text_secondary)
                            .text_size(theme.typography.micro)
                            .child(format!("{}%", progress.percent)),
                    ),
            )
            .child(div().flex().items_center().justify_between().child(status_button).child(edit_button))
    }

    fn render_board(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut columns = Vec::new();
        for status in [TaskStatus::Pending, TaskStatus::InProgress, TaskStatus::Blocked, TaskStatus::Done] {
            let (fg, _bg, border) = status_palette(theme, status);
            let matching: Vec<&Task> = self.tasks.iter().filter(|task| task.status == status).collect();
            let mut column = div()
                .id(format!("task-column-{}", status_key(status)))
                .flex()
                .flex_col()
                .gap(theme.spacing.sm)
                .flex_1()
                .min_w(px(132.0))
                .p(theme.spacing.sm)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(border)
                .bg(theme.colors.surface_muted)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(fg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(theme.typography.sm)
                                .child(status.label_zh()),
                        )
                        .child(components::badge(theme, format!("{}", matching.len()), BadgeTone::Neutral)),
                );
            if matching.is_empty() {
                column = column.child(
                    div()
                        .py(theme.spacing.md)
                        .text_color(theme.colors.text_muted)
                        .text_size(theme.typography.micro)
                        .child("暂无任务"),
                );
            }
            for task in matching {
                column = column.child(self.render_board_card(task, theme, cx));
            }
            columns.push(column.into_any_element());
        }
        div().flex().flex_wrap().items_start().gap(theme.spacing.sm).children(columns).into_any_element()
    }
}

fn task_progress(task: &Task) -> TaskProgress {
    summarize_tasks(std::slice::from_ref(task))
}

fn status_key(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Pending => "pending",
        TaskStatus::InProgress => "in_progress",
        TaskStatus::Blocked => "blocked",
        TaskStatus::Done => "done",
    }
}

fn status_palette(theme: &Theme, status: TaskStatus) -> (Rgba, Rgba, Rgba) {
    let c = theme.colors;
    match status {
        TaskStatus::Pending => (c.text_secondary, c.surface_muted, c.border),
        TaskStatus::InProgress => (c.accent, c.accent_soft, c.accent),
        TaskStatus::Blocked => (c.danger, c.danger_soft, c.danger),
        TaskStatus::Done => (c.text_primary, c.selected, c.border_strong),
    }
}

fn status_pill(theme: &Theme, status: TaskStatus) -> Div {
    let (fg, bg, border) = status_palette(theme, status);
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
        .text_size(theme.typography.micro)
        .font(fonts::ui_font())
        .cursor_pointer()
        .child(status.label_zh())
}

fn progress_bar(theme: &Theme, percent: u8, width: f32) -> Div {
    let fraction = f32::from(percent.min(100)) / 100.0;
    div()
        .w(px(width))
        .h(px(6.0))
        .rounded(theme.radii.pill)
        .bg(theme.colors.surface_muted)
        .overflow_hidden()
        .child(div().h_full().w(relative(fraction)).rounded(theme.radii.pill).bg(theme.colors.accent))
}

impl Render for TaskBoard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.ensure_input(cx);
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let summary = self.summary();
        let editing = self.editing_task_id.is_some();
        let mode_label = self.mode.toggled().label_zh();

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
                    .child(icons::icon(Icon::Folder).text_color(c.text_secondary))
                    .child(
                        div()
                            .font(fonts::ui_font())
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("任务"),
                    )
                    .child(components::badge(&theme, format!("{} 项", self.tasks.len()), BadgeTone::Neutral)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(motion::reveal(
                        (
                            "task-board-mode-button",
                            if self.mode == TaskBoardMode::Tree { 0u64 } else { 1u64 },
                        ),
                        components::button(
                            &theme,
                            "task-board-toggle-mode",
                            mode_label,
                            ButtonVariant::Ghost,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_mode();
                            cx.notify();
                        })),
                        self.reveal_spec(MotionSpeed::Fast, 0.0),
                    ))
                    .child(
                        components::button(&theme, "task-board-refresh", "刷新", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.refresh();
                                cx.notify();
                            })),
                    ),
            );

        let summary_line = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .child(progress_bar(&theme, summary.percent, 140.0))
            .child(div().text_color(c.text_secondary).text_size(theme.typography.xs).child(
                if summary.total == 0 {
                    format!("{} 项任务 · 尚未设置计数", summary.tasks)
                } else {
                    format!(
                        "进度 {}/{} · {}% · {} 项任务",
                        summary.done, summary.total, summary.percent, summary.tasks
                    )
                },
            ));

        let mut draft_row =
            div().flex().items_center().gap(theme.spacing.sm).child(div().flex_1().child(input));
        if editing {
            draft_row = draft_row.child(
                components::button(&theme, "task-draft-cancel", "取消", ButtonVariant::Ghost).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.cancel_edit();
                        if let Some(input) = this.input.clone() {
                            input.update(cx, |input, cx| input.clear(window, cx));
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        draft_row = draft_row.child(
            components::button(
                &theme,
                "task-draft-submit",
                if editing { "保存" } else { "添加" },
                ButtonVariant::Primary,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let text = this
                    .input
                    .as_ref()
                    .map(|input| input.read(cx).content().trim().to_owned())
                    .unwrap_or_default();
                let succeeded = this.submit_draft(&text).is_ok();
                if succeeded {
                    if let Some(input) = this.input.clone() {
                        input.update(cx, |input, cx| input.clear(window, cx));
                    }
                }
                cx.notify();
            })),
        );

        let body = if self.tasks.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .py(px(32.0))
                .text_color(c.text_muted)
                .text_size(theme.typography.sm)
                .child("暂无任务，先在上方添加一条计划")
                .into_any_element()
        } else if self.mode == TaskBoardMode::Tree {
            let mut rows = Vec::new();
            self.collect_tree_rows(&self.nodes, 0, &theme, cx, &mut rows);
            div().flex().flex_col().gap(theme.spacing.xs).children(rows).into_any_element()
        } else {
            self.render_board(&theme, cx)
        };

        let mut root = div()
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
            .child(summary_line)
            .child(draft_row);
        if let Some(error) = self.last_error.as_ref().or(self.structure_error.as_ref()) {
            root = root.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .bg(c.danger_soft)
                    .text_color(c.danger)
                    .text_size(theme.typography.xs)
                    .child(error.clone()),
            );
        }
        let body_wrap = div().child(body);
        root.child(div().id("task-board-scroll").flex_1().min_h(px(0.0)).overflow_y_scroll().child(
            motion::reveal(
                ("task-board-body", self.transition_epoch),
                body_wrap,
                self.reveal_spec(MotionSpeed::Normal, 3.0),
            ),
        ))
    }
}
