//! Composer 菜单状态机：分组、pending 灰显、跨组导航、IME 放行与下钻。

use crate::composer::file_ref::{FileCandidate, candidate_description, candidate_label};
use crate::composer::slash::BuiltinCommand;
use crate::composer::trigger::TriggerChar;

/// 一条真实技能候选（来自 Just 目录 effective 启用且 user_invocable）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposerSkill {
    /// 技能 kebab-case 名称。
    pub name: String,
    /// 技能说明。
    pub description: String,
}

/// 一条 pi prompt 模板候选。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposerTemplate {
    /// 模板命令名。
    pub name: String,
    /// frontmatter description。
    pub description: String,
    /// frontmatter argument-hint。
    pub argument_hint: Option<String>,
}

/// / 菜单的技能与模板数据源。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposerSources {
    /// 技能。
    pub skills: Vec<ComposerSkill>,
    /// 模板。
    pub templates: Vec<ComposerTemplate>,
}

/// 菜单分组类型与固定顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuGroupKind {
    /// @ 文件/文件夹。
    Files,
    /// / 指令。
    Commands,
    /// / 技能。
    Skills,
    /// / 模板。
    Templates,
}

impl MenuGroupKind {
    /// 分组标题。
    pub const fn title(self) -> &'static str {
        match self {
            Self::Files => "文件/文件夹",
            Self::Commands => "指令",
            Self::Skills => "技能",
            Self::Templates => "模板",
        }
    }
}

/// 菜单项携带的值：文件引用或 / 插入文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuValue {
    /// 文件/目录候选。
    File(FileCandidate),
    /// 选中后插入到草稿的文本（含尾部空格）。
    Insert {
        /// 插入文本。
        text: String,
    },
}

/// 一行菜单项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// 主标签。
    pub label: String,
    /// 说明（父目录/命令说明）。
    pub description: String,
    /// 值。
    pub value: MenuValue,
}

impl MenuItem {
    /// 是否是目录（用于 Tab 下钻与 drill 提示）。
    pub fn is_directory(&self) -> bool {
        matches!(&self.value, MenuValue::File(candidate) if candidate.kind == crate::composer::file_ref::FileKind::Directory)
    }

    /// / 项的插入文本。
    pub fn insertion_text(&self) -> Option<&str> {
        match &self.value {
            MenuValue::Insert { text } => Some(text),
            MenuValue::File(_) => None,
        }
    }
}

/// 分组加载状态；Pending 时保留旧候选并灰显。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuGroupStatus {
    /// 正在刷新/加载。
    Pending,
    /// 已就绪。
    Ready,
    /// 失败。
    Failed,
}

/// 一个菜单分组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuGroup {
    /// 分组类型。
    pub kind: MenuGroupKind,
    /// 状态。
    pub status: MenuGroupStatus,
    /// 候选（Pending 时可为上一次的旧候选）。
    pub items: Vec<MenuItem>,
}

/// 高亮位置（分组下标 + 项下标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuPosition {
    /// groups 下标。
    pub group: usize,
    /// items 下标。
    pub item: usize,
}

/// 触发标识（用于记住 dismissed，直到触发关闭或换成新触发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TriggerIdentity {
    /// 触发字符。
    pub trigger: TriggerChar,
    /// 触发起点字节。
    pub span_start: usize,
}

/// 菜单键位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMenuKey {
    /// ↑
    Up,
    /// ↓
    Down,
    /// Enter
    Enter,
    /// Tab
    Tab,
    /// Esc
    Escape,
    /// Shift+Tab
    ShiftTab,
}

/// 菜单键位/鼠标动作结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuKeyOutcome {
    /// 已消费，但无选择（含 pending 组吞掉 Enter）。
    Handled,
    /// 未消费（菜单关闭或 IME 组合中）。
    Ignored,
    /// 关闭并记住 dismissed。
    Dismissed,
    /// 选中高亮项。
    Selected(MenuItem),
    /// Tab 下钻目录。
    Drill(MenuItem),
}

/// 纯菜单状态机。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposerMenuState {
    /// 是否处于打开态（可见性还需看 has_visible_items）。
    pub open: bool,
    /// 当前触发的身份。
    pub trigger: Option<TriggerIdentity>,
    /// 分组。
    pub groups: Vec<MenuGroup>,
    /// 高亮。
    pub highlight: Option<MenuPosition>,
    /// 单调代次（异步结果丢弃用）。
    pub generation: u64,
    /// 被 Esc/Shift+Tab 关闭的触发；同一触发不再自动重开。
    pub dismissed: Option<TriggerIdentity>,
}

impl ComposerMenuState {
    /// 是否为该触发记住了 dismissed。
    pub fn is_dismissed(&self, trigger: TriggerIdentity) -> bool {
        self.dismissed == Some(trigger)
    }

    /// 新触发/新查询打开菜单：按给定分组 seed 为 Pending，清空旧候选。
    pub fn open_with_groups(&mut self, trigger: TriggerIdentity, kinds: &[MenuGroupKind]) {
        if self.dismissed.is_some_and(|dismissed| dismissed != trigger) {
            self.dismissed = None;
        }
        self.trigger = Some(trigger);
        self.groups = kinds
            .iter()
            .map(|kind| MenuGroup { kind: *kind, status: MenuGroupStatus::Pending, items: Vec::new() })
            .collect();
        self.highlight = None;
        self.generation = self.generation.wrapping_add(1);
        self.open = !self.is_dismissed(trigger);
    }

    /// 同一触发查询细化：保留旧候选与高亮，全部组置 Pending。
    pub fn begin_pending(&mut self) {
        if !self.open {
            return;
        }
        for group in &mut self.groups {
            group.status = MenuGroupStatus::Pending;
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// 某组候选到达。
    pub fn settle_group(&mut self, kind: MenuGroupKind, items: Vec<MenuItem>) {
        if !self.open {
            return;
        }
        let Some(index) = self.groups.iter().position(|group| group.kind == kind) else {
            return;
        };
        self.groups[index].status = MenuGroupStatus::Ready;
        self.groups[index].items = items;
        if self.groups.iter().all(|group| group.status != MenuGroupStatus::Pending)
            && self.groups.iter().all(|group| group.items.is_empty())
        {
            self.close();
            return;
        }
        self.revalidate_highlight();
    }

    /// 某组加载失败：移除该组；若已无内容则关闭。
    pub fn fail_group(&mut self, kind: MenuGroupKind) {
        if !self.open {
            return;
        }
        self.groups.retain(|group| group.kind != kind);
        if self.groups.is_empty() || self.groups.iter().all(|group| group.items.is_empty()) {
            self.close();
            return;
        }
        self.highlight = None;
        self.revalidate_highlight();
    }

    fn valid_ready_position(&self, position: MenuPosition) -> bool {
        self.groups
            .get(position.group)
            .is_some_and(|group| group.status == MenuGroupStatus::Ready && position.item < group.items.len())
    }

    fn first_ready_position(&self) -> Option<MenuPosition> {
        for (group_index, group) in self.groups.iter().enumerate() {
            if group.status == MenuGroupStatus::Ready && !group.items.is_empty() {
                return Some(MenuPosition { group: group_index, item: 0 });
            }
        }
        None
    }

    fn revalidate_highlight(&mut self) {
        if let Some(position) = self.highlight {
            if self.valid_ready_position(position) {
                return;
            }
            if self.groups.get(position.group).is_some_and(|group| group.status == MenuGroupStatus::Pending) {
                return;
            }
        }
        self.highlight = self.first_ready_position();
    }

    /// 关闭菜单并保留 generation；清空候选。
    pub fn close(&mut self) {
        self.open = false;
        self.groups.clear();
        self.highlight = None;
    }

    /// Esc/Shift+Tab：关闭并记住当前触发。
    pub fn dismiss(&mut self) {
        if let Some(trigger) = self.trigger {
            self.dismissed = Some(trigger);
        }
        self.close();
    }

    /// 触发关闭/消失时清除 dismissed。
    pub fn clear_dismissed(&mut self) {
        self.dismissed = None;
    }

    /// 当前是否有可渲染行（无空态）。
    pub fn has_visible_items(&self) -> bool {
        self.open && self.groups.iter().any(|group| !group.items.is_empty())
    }

    /// 高亮项引用。
    pub fn highlighted_item(&self) -> Option<&MenuItem> {
        let position = self.highlight?;
        self.groups.get(position.group)?.items.get(position.item)
    }

    /// 高亮组是否 Pending（旧候选灰显、Enter 吞掉）。
    pub fn highlight_pending(&self) -> bool {
        self.highlight
            .and_then(|position| self.groups.get(position.group))
            .is_some_and(|group| group.status == MenuGroupStatus::Pending)
    }

    fn ready_positions(&self) -> Vec<MenuPosition> {
        let mut out = Vec::new();
        for (group_index, group) in self.groups.iter().enumerate() {
            if group.status != MenuGroupStatus::Ready {
                continue;
            }
            for item in 0..group.items.len() {
                out.push(MenuPosition { group: group_index, item });
            }
        }
        out
    }

    /// ↑↓ 跨组循环；pending 组不参与移动。
    pub fn move_highlight(&mut self, delta: i32) -> bool {
        if !self.open {
            return false;
        }
        let positions = self.ready_positions();
        if positions.is_empty() {
            return false;
        }
        let current =
            self.highlight.and_then(|highlight| positions.iter().position(|position| *position == highlight));
        let next_index = match current {
            Some(index) => {
                let len = positions.len() as i32;
                ((index as i32 + delta).rem_euclid(len)) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    positions.len() - 1
                }
            }
        };
        let next = positions[next_index];
        if self.highlight == Some(next) {
            return false;
        }
        self.highlight = Some(next);
        true
    }

    /// 鼠标悬停高亮：只接受 ready 组有效项。
    pub fn hover(&mut self, group: usize, item: usize) -> bool {
        if !self.open {
            return false;
        }
        let position = MenuPosition { group, item };
        if !self.valid_ready_position(position) {
            return false;
        }
        if self.highlight == Some(position) {
            return false;
        }
        self.highlight = Some(position);
        true
    }

    fn activate(&mut self, position: MenuPosition, tab: bool) -> MenuKeyOutcome {
        let Some(group) = self.groups.get(position.group) else {
            return MenuKeyOutcome::Ignored;
        };
        if group.status == MenuGroupStatus::Pending {
            return MenuKeyOutcome::Handled;
        }
        let Some(item) = group.items.get(position.item).cloned() else {
            return MenuKeyOutcome::Ignored;
        };
        if tab && item.is_directory() { MenuKeyOutcome::Drill(item) } else { MenuKeyOutcome::Selected(item) }
    }

    /// 键盘仲裁：IME 组合中全部放行；pending 高亮组吞掉 Enter。
    pub fn handle_key(&mut self, key: ComposerMenuKey, ime_composing: bool) -> MenuKeyOutcome {
        if ime_composing || !self.open {
            return MenuKeyOutcome::Ignored;
        }
        match key {
            ComposerMenuKey::Escape | ComposerMenuKey::ShiftTab => {
                self.dismiss();
                MenuKeyOutcome::Dismissed
            }
            ComposerMenuKey::Up => {
                self.move_highlight(-1);
                MenuKeyOutcome::Handled
            }
            ComposerMenuKey::Down => {
                self.move_highlight(1);
                MenuKeyOutcome::Handled
            }
            ComposerMenuKey::Enter => match self.highlight {
                Some(position) => self.activate(position, false),
                None => MenuKeyOutcome::Handled,
            },
            ComposerMenuKey::Tab => match self.highlight {
                Some(position) => self.activate(position, true),
                None => MenuKeyOutcome::Handled,
            },
        }
    }

    /// 鼠标 mousedown：pending 组不选，ready 项选中。
    pub fn click(&mut self, group: usize, item: usize) -> MenuKeyOutcome {
        if !self.open {
            return MenuKeyOutcome::Ignored;
        }
        let position = MenuPosition { group, item };
        let Some(target_group) = self.groups.get(group) else {
            return MenuKeyOutcome::Ignored;
        };
        if target_group.status == MenuGroupStatus::Pending {
            return MenuKeyOutcome::Handled;
        }
        if !self.valid_ready_position(position) {
            return MenuKeyOutcome::Ignored;
        }
        self.highlight = Some(position);
        self.activate(position, false)
    }

    /// 高亮项在可视行中的下标（分组标题也占一行；空分组不渲染）。
    pub fn highlight_visual_index(&self) -> Option<usize> {
        let target = self.highlight?;
        let mut index = 0usize;
        for (group_index, group) in self.groups.iter().enumerate() {
            if group.items.is_empty() {
                continue;
            }
            index += 1; // 分组标题
            for item_index in 0..group.items.len() {
                if group_index == target.group && item_index == target.item {
                    return Some(index);
                }
                index += 1;
            }
        }
        None
    }
}

/// @ 候选 → 菜单项。
pub fn file_menu_items(candidates: &[FileCandidate]) -> Vec<MenuItem> {
    candidates
        .iter()
        .map(|candidate| MenuItem {
            label: candidate_label(candidate),
            description: candidate_description(candidate),
            value: MenuValue::File(candidate.clone()),
        })
        .collect()
}

fn matches_query(name: &str, description: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let needle = query.to_lowercase();
    name.to_lowercase().contains(&needle) || description.to_lowercase().contains(&needle)
}

/// / 菜单分组内容（指令 → 技能 → 模板）；query 过滤名称与说明。
pub fn slash_groups(query: &str, sources: &ComposerSources) -> Vec<(MenuGroupKind, Vec<MenuItem>)> {
    let commands: Vec<MenuItem> = BuiltinCommand::ALL
        .into_iter()
        .filter(|command| matches_query(command.name(), command.description(), query))
        .map(|command| MenuItem {
            label: command.name().to_owned(),
            description: command.description().to_owned(),
            value: MenuValue::Insert { text: format!("/{} ", command.name()) },
        })
        .collect();
    let skills: Vec<MenuItem> = sources
        .skills
        .iter()
        .filter(|skill| matches_query(&skill.name, &skill.description, query))
        .map(|skill| MenuItem {
            label: skill.name.clone(),
            description: skill.description.clone(),
            value: MenuValue::Insert { text: format!("/{} ", skill.name) },
        })
        .collect();
    let templates: Vec<MenuItem> = sources
        .templates
        .iter()
        .filter(|template| matches_query(&template.name, template.description.as_str(), query))
        .map(|template| {
            let description = if template.description.trim().is_empty() {
                template.argument_hint.clone().unwrap_or_default()
            } else if let Some(hint) = &template.argument_hint {
                format!("{} · {hint}", template.description)
            } else {
                template.description.clone()
            };
            MenuItem {
                label: template.name.clone(),
                description,
                value: MenuValue::Insert { text: format!("/{} ", template.name) },
            }
        })
        .collect();
    vec![
        (MenuGroupKind::Commands, commands),
        (MenuGroupKind::Skills, skills),
        (MenuGroupKind::Templates, templates),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::file_ref::{FileCandidate, FileKind};
    use crate::composer::trigger::TriggerChar;

    fn trigger(start: usize) -> TriggerIdentity {
        TriggerIdentity { trigger: TriggerChar::Slash, span_start: start }
    }

    fn item(label: &str) -> MenuItem {
        MenuItem {
            label: label.to_owned(),
            description: format!("{label} 说明"),
            value: MenuValue::Insert { text: format!("/{label} ") },
        }
    }

    fn file_item(path: &str, kind: FileKind) -> MenuItem {
        MenuItem {
            label: path.to_owned(),
            description: "工作区根".to_owned(),
            value: MenuValue::File(FileCandidate { path: path.to_owned(), kind }),
        }
    }

    #[test]
    fn empty_all_ready_closes_and_pending_keeps_old_items() {
        let mut state = ComposerMenuState::default();
        state.open_with_groups(trigger(0), &[MenuGroupKind::Commands, MenuGroupKind::Skills]);
        assert!(!state.has_visible_items());
        state.settle_group(MenuGroupKind::Commands, vec![item("compact")]);
        assert!(state.has_visible_items());
        assert_eq!(state.highlight, Some(MenuPosition { group: 0, item: 0 }));
        state.begin_pending();
        assert_eq!(state.groups[0].status, MenuGroupStatus::Pending);
        assert_eq!(state.groups[0].items.len(), 1, "pending 保留旧候选");
        assert_eq!(state.handle_key(ComposerMenuKey::Enter, false), MenuKeyOutcome::Handled);
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        state.settle_group(MenuGroupKind::Commands, vec![]);
        state.settle_group(MenuGroupKind::Skills, vec![]);
        assert!(!state.open);
        assert!(state.groups.is_empty());
    }

    #[test]
    fn navigation_wraps_across_groups_and_skips_pending() {
        let mut state = ComposerMenuState::default();
        state.open_with_groups(
            trigger(0),
            &[MenuGroupKind::Commands, MenuGroupKind::Skills, MenuGroupKind::Templates],
        );
        state.settle_group(MenuGroupKind::Commands, vec![item("compact"), item("model")]);
        state.settle_group(MenuGroupKind::Skills, vec![item("review")]);
        state.settle_group(MenuGroupKind::Templates, vec![item("plan")]);
        assert_eq!(state.highlight, Some(MenuPosition { group: 0, item: 0 }));
        assert_eq!(state.handle_key(ComposerMenuKey::Up, false), MenuKeyOutcome::Handled);
        assert_eq!(state.highlight, Some(MenuPosition { group: 2, item: 0 }));
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        assert_eq!(state.highlight, Some(MenuPosition { group: 0, item: 0 }));
        state.begin_pending();
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        assert_eq!(state.highlight, Some(MenuPosition { group: 0, item: 0 }), "pending 不移动");
        state.settle_group(MenuGroupKind::Commands, vec![item("compact"), item("model")]);
        state.settle_group(MenuGroupKind::Skills, vec![item("review")]);
        state.settle_group(MenuGroupKind::Templates, vec![item("plan")]);
        state.highlight = Some(MenuPosition { group: 0, item: 0 });
        state.groups[1].status = MenuGroupStatus::Pending;
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        assert_eq!(state.highlight, Some(MenuPosition { group: 0, item: 1 }));
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        assert_eq!(state.highlight, Some(MenuPosition { group: 2, item: 0 }), "跳过 pending 组");
    }

    #[test]
    fn escape_shift_tab_dismiss_until_new_trigger_and_ime_passes_all() {
        let mut state = ComposerMenuState::default();
        state.open_with_groups(trigger(4), &[MenuGroupKind::Commands]);
        state.settle_group(MenuGroupKind::Commands, vec![item("compact")]);
        for key in [
            ComposerMenuKey::Up,
            ComposerMenuKey::Down,
            ComposerMenuKey::Enter,
            ComposerMenuKey::Tab,
            ComposerMenuKey::Escape,
            ComposerMenuKey::ShiftTab,
        ] {
            assert_eq!(state.handle_key(key, true), MenuKeyOutcome::Ignored);
        }
        assert!(state.open);
        assert_eq!(state.handle_key(ComposerMenuKey::Escape, false), MenuKeyOutcome::Dismissed);
        assert!(!state.open);
        assert!(state.is_dismissed(trigger(4)));
        assert!(!state.is_dismissed(trigger(8)));
        state.open_with_groups(trigger(4), &[MenuGroupKind::Commands]);
        assert!(!state.open, "同一触发被 dismissed 不重开");
        state.open_with_groups(trigger(8), &[MenuGroupKind::Commands]);
        assert!(state.open);
        state.settle_group(MenuGroupKind::Commands, vec![item("compact")]);
        assert_eq!(state.handle_key(ComposerMenuKey::ShiftTab, false), MenuKeyOutcome::Dismissed);
    }

    #[test]
    fn enter_selects_tab_drills_directories_and_click_selects_ready_only() {
        let mut state = ComposerMenuState::default();
        state.open_with_groups(trigger(0), &[MenuGroupKind::Files]);
        state.settle_group(
            MenuGroupKind::Files,
            vec![file_item("src", FileKind::Directory), file_item("main.rs", FileKind::File)],
        );
        assert_eq!(
            state.handle_key(ComposerMenuKey::Tab, false),
            MenuKeyOutcome::Drill(file_item("src", FileKind::Directory))
        );
        assert_eq!(state.handle_key(ComposerMenuKey::Down, false), MenuKeyOutcome::Handled);
        assert_eq!(
            state.handle_key(ComposerMenuKey::Tab, false),
            MenuKeyOutcome::Selected(file_item("main.rs", FileKind::File))
        );
        assert_eq!(
            state.handle_key(ComposerMenuKey::Enter, false),
            MenuKeyOutcome::Selected(file_item("main.rs", FileKind::File))
        );
        assert_eq!(state.click(0, 0), MenuKeyOutcome::Selected(file_item("src", FileKind::Directory)));
        assert!(state.hover(0, 1));
        assert!(!state.hover(0, 99));
        state.groups[0].status = MenuGroupStatus::Pending;
        assert_eq!(state.click(0, 0), MenuKeyOutcome::Handled);
        assert!(!state.hover(0, 1));
    }

    #[test]
    fn visual_index_counts_headers_and_items() {
        let mut state = ComposerMenuState::default();
        state.open_with_groups(trigger(0), &[MenuGroupKind::Commands, MenuGroupKind::Skills]);
        state.settle_group(MenuGroupKind::Commands, vec![item("a"), item("b")]);
        state.settle_group(MenuGroupKind::Skills, vec![item("c")]);
        state.highlight = Some(MenuPosition { group: 1, item: 0 });
        assert_eq!(state.highlight_visual_index(), Some(4));
        state.groups[1].items.clear();
        assert_eq!(state.highlight_visual_index(), None);
    }

    #[test]
    fn slash_groups_order_filter_and_insert_text() {
        let sources = ComposerSources {
            skills: vec![ComposerSkill {
                name: "review-code".to_owned(),
                description: "审查代码".to_owned(),
            }],
            templates: vec![ComposerTemplate {
                name: "plan".to_owned(),
                description: "制定计划".to_owned(),
                argument_hint: Some("[focus]".to_owned()),
            }],
        };
        let groups = slash_groups("", &sources);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].0, MenuGroupKind::Commands);
        assert_eq!(groups[0].1.len(), BuiltinCommand::ALL.len());
        assert_eq!(groups[1].0, MenuGroupKind::Skills);
        assert_eq!(groups[2].0, MenuGroupKind::Templates);
        assert_eq!(groups[0].1[0].label, "compact");
        assert_eq!(groups[0].1[0].insertion_text(), Some("/compact "));
        assert_eq!(groups[1].1[0].label, "review-code");
        assert_eq!(groups[1].1[0].insertion_text(), Some("/review-code "));
        assert!(groups[2].1[0].description.contains("[focus]"));
        let filtered = slash_groups("review", &sources);
        assert_eq!(filtered[0].1.len(), 0);
        assert_eq!(filtered[1].1.len(), 1);
        assert_eq!(filtered[2].1.len(), 0);
        let compact = slash_groups("compact", &sources);
        assert_eq!(compact[0].1.len(), 1);
        assert_eq!(compact[0].1[0].label, "compact");
    }

    #[test]
    fn file_menu_only_contains_files_and_folders() {
        let items = file_menu_items(&[
            FileCandidate { path: "src".to_owned(), kind: FileKind::Directory },
            FileCandidate { path: "README.md".to_owned(), kind: FileKind::File },
        ]);
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| matches!(item.value, MenuValue::File(_))));
        assert_eq!(items[0].label, "src/");
        assert_eq!(items[1].label, "README.md");
    }
}
