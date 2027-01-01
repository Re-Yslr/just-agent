//! 右栏「会话」面板的纯逻辑：子代理排序/自动折叠、相对时间、主目录路径缩写与面包屑。
//! 不依赖 GPUI 实体或后端类型，便于单元测试；渲染在 just-app。

/// 会话面板中的子代理状态（映射自 just-subagents 的 SubagentStatus）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionSubagentStatus {
    Running,
    Done,
    Inactive,
}

impl SessionSubagentStatus {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Done => "已完成",
            Self::Inactive => "未运行",
        }
    }
}

/// 一个子代理的 UI 投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSubagentItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: SessionSubagentStatus,
    pub parent_id: String,
    pub root_id: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub ended_at: Option<i64>,
    pub active_started_at: Option<i64>,
}

impl SessionSubagentItem {
    /// 展示 label：描述优先，空则名称。
    pub fn label(&self) -> &str {
        if self.description.trim().is_empty() { &self.name } else { &self.description }
    }

    /// 次级名称（始终是唯一 name，用于 tooltip/无障碍）。
    pub fn name_or_id(&self) -> &str {
        if self.name.trim().is_empty() { &self.id } else { &self.name }
    }
}

/// 自动折叠规则下的可见列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSubagentList {
    /// 排序后实际显示的行。
    pub visible: Vec<SessionSubagentItem>,
    /// 排序后的全部条目（供标题总数/切换展开时使用）。
    pub ordered: Vec<SessionSubagentItem>,
    /// 是否处于折叠状态（>10 且未手动展开）。
    pub collapsed: bool,
    /// 是否显示展开/收起行（总数 >10）。
    pub can_toggle: bool,
    /// 运行中的数量。
    pub running_count: usize,
    /// 被折叠隐藏的数量。
    pub hidden_count: usize,
}

/// 自动折叠阈值：总数 ≤10 全显示且无折叠按钮。
pub const SUBAGENT_AUTO_COLLAPSE_THRESHOLD: usize = 10;
/// 折叠时最多显示的运行中子代理数量。
pub const SUBAGENT_COLLAPSED_RUNNING_LIMIT: usize = 4;

/// 排序：running（开始时间新→旧）→ done（结束时间新→旧）→ inactive（更新时间新→旧）；
/// 同一时间按 id 升序稳定 tiebreak。
pub fn sort_subagents(items: &[SessionSubagentItem]) -> Vec<SessionSubagentItem> {
    let mut ordered = items.to_vec();
    ordered.sort_by(|left, right| {
        let rank = |status: SessionSubagentStatus| match status {
            SessionSubagentStatus::Running => 0u8,
            SessionSubagentStatus::Done => 1u8,
            SessionSubagentStatus::Inactive => 2u8,
        };
        let left_rank = rank(left.status);
        let right_rank = rank(right.status);
        if left_rank != right_rank {
            return left_rank.cmp(&right_rank);
        }
        let left_time = match left.status {
            SessionSubagentStatus::Running => left.active_started_at.unwrap_or(left.updated_at),
            SessionSubagentStatus::Done => left.ended_at.unwrap_or(left.updated_at),
            SessionSubagentStatus::Inactive => left.updated_at,
        };
        let right_time = match right.status {
            SessionSubagentStatus::Running => right.active_started_at.unwrap_or(right.updated_at),
            SessionSubagentStatus::Done => right.ended_at.unwrap_or(right.updated_at),
            SessionSubagentStatus::Inactive => right.updated_at,
        };
        right_time.cmp(&left_time).then_with(|| left.id.cmp(&right.id))
    });
    ordered
}

/// 按自动折叠规则生成可见行；expanded 是用户手动「展开全部」状态。
pub fn arrange_subagents(items: &[SessionSubagentItem], expanded: bool) -> SessionSubagentList {
    let ordered = sort_subagents(items);
    let total = ordered.len();
    let running_count = ordered.iter().filter(|item| item.status == SessionSubagentStatus::Running).count();
    let can_toggle = total > SUBAGENT_AUTO_COLLAPSE_THRESHOLD;
    let collapsed = can_toggle && !expanded;
    let visible: Vec<SessionSubagentItem> = if collapsed {
        ordered
            .iter()
            .filter(|item| item.status == SessionSubagentStatus::Running)
            .take(SUBAGENT_COLLAPSED_RUNNING_LIMIT)
            .cloned()
            .collect()
    } else {
        ordered.clone()
    };
    let hidden_count = total.saturating_sub(visible.len());
    SessionSubagentList { visible, ordered, collapsed, can_toggle, running_count, hidden_count }
}

/// 中文相对时间（刚刚 / N 分钟前 / N 小时前 / N 天前）。
pub fn relative_time_zh(now_ms: i64, then_ms: i64) -> String {
    let diff = now_ms.saturating_sub(then_ms).max(0);
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 86_400_000;
    if diff < MINUTE {
        "刚刚".to_owned()
    } else if diff < HOUR {
        format!("{} 分钟前", diff / MINUTE)
    } else if diff < DAY {
        format!("{} 小时前", diff / HOUR)
    } else {
        format!("{} 天前", diff / DAY)
    }
}

/// 运行耗时（秒 / 分秒 / 时分）。
pub fn elapsed_zh(start_ms: i64, now_ms: i64) -> String {
    let seconds = now_ms.saturating_sub(start_ms).max(0) / 1000;
    if seconds < 60 {
        format!("{seconds} 秒")
    } else if seconds < 3_600 {
        format!("{} 分 {:02} 秒", seconds / 60, seconds % 60)
    } else {
        format!("{} 小时 {:02} 分", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

fn trim_trailing_separators(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        path
    } else if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        // 盘符根（C:\）保留反斜杠语义。
        path
    } else {
        trimmed
    }
}

fn split_last_component(path: &str) -> (&str, &str) {
    let trimmed = trim_trailing_separators(path);
    if let Some(index) = trimmed.rfind(['/', '\\']) {
        let name = &trimmed[index + 1..];
        if name.is_empty() { (trimmed, "") } else { (name, &trimmed[..index]) }
    } else {
        (trimmed, "")
    }
}

fn strip_home_prefix<'a>(path: &'a str, home: &str) -> Option<&'a str> {
    let home = trim_trailing_separators(home.trim());
    if home.is_empty() || path.len() < home.len() {
        return None;
    }
    let prefix = &path[..home.len()];
    if !prefix.eq_ignore_ascii_case(home) {
        return None;
    }
    let rest = &path[home.len()..];
    if rest.is_empty() {
        return Some("");
    }
    if rest.starts_with('/') || rest.starts_with('\\') {
        Some(rest.trim_start_matches(['/', '\\']))
    } else {
        None
    }
}

/// 拆分主目录显示：返回 (目录名, 父目录展示, 完整路径)。
/// home 前缀（大小写不敏感）缩写为 `~`，如 `~/projects`；其余保持原分隔符。
pub fn split_home_display(path: &str, home: Option<&str>) -> (String, String, String) {
    let full = trim_trailing_separators(path).to_owned();
    let (name, parent_raw) = split_last_component(path);
    let name = name.to_owned();
    let parent_display = if let Some(rest) = home.and_then(|home| strip_home_prefix(path, home)) {
        if rest.is_empty() {
            "~".to_owned()
        } else {
            let rest = trim_trailing_separators(rest);
            let rest = rest.replace('\\', "/");
            match rest.rfind('/') {
                Some(index) => format!("~/{}", &rest[..index]),
                None => "~".to_owned(),
            }
        }
    } else if parent_raw.is_empty() {
        String::new()
    } else {
        parent_raw.to_owned()
    };
    (name, parent_display, full)
}

/// 面包屑：父标题缺失时只返回子标题（不合成假父级）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBreadcrumb {
    pub parent: Option<String>,
    pub child: String,
}

pub fn breadcrumb(parent_title: Option<&str>, child_title: &str) -> SessionBreadcrumb {
    let child = child_title.trim();
    let child = if child.is_empty() { "子智能体" } else { child };
    let parent = parent_title.map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned);
    SessionBreadcrumb { parent, child: child.to_owned() }
}

/// 会话面板的展开状态（app 持有；分栏折叠不持久化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPanelState {
    /// 环境分栏展开（默认 true）。
    pub environment_expanded: bool,
    /// 子智能体分栏展开（默认 true）。
    pub subagents_expanded: bool,
    /// 子代理列表手动展开全部（默认 false；仅保留到面板卸载/会话切换）。
    pub subagents_show_all: bool,
}

impl Default for SessionPanelState {
    fn default() -> Self {
        Self { environment_expanded: true, subagents_expanded: true, subagents_show_all: false }
    }
}

impl SessionPanelState {
    pub fn toggle_environment(&mut self) {
        self.environment_expanded = !self.environment_expanded;
    }

    pub fn toggle_subagents(&mut self) {
        self.subagents_expanded = !self.subagents_expanded;
    }

    pub fn toggle_show_all(&mut self) {
        self.subagents_show_all = !self.subagents_show_all;
    }

    pub fn reset_list_expansion(&mut self) {
        self.subagents_show_all = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, status: SessionSubagentStatus, at: i64) -> SessionSubagentItem {
        SessionSubagentItem {
            id: id.to_owned(),
            name: format!("agent-{id}"),
            description: format!("描述 {id}"),
            status,
            parent_id: "root".to_owned(),
            root_id: "root".to_owned(),
            created_at: at,
            updated_at: at,
            ended_at: if status == SessionSubagentStatus::Done { Some(at) } else { None },
            active_started_at: if status == SessionSubagentStatus::Running { Some(at) } else { None },
        }
    }

    #[test]
    fn sorts_running_then_done_then_inactive_with_time_and_id_tiebreak() {
        let items = vec![
            item("inactive-old", SessionSubagentStatus::Inactive, 10),
            item("done-old", SessionSubagentStatus::Done, 20),
            item("running-old", SessionSubagentStatus::Running, 30),
            item("running-new", SessionSubagentStatus::Running, 40),
            item("done-new", SessionSubagentStatus::Done, 50),
            item("inactive-new", SessionSubagentStatus::Inactive, 60),
            item("a-tie", SessionSubagentStatus::Running, 40),
        ];
        let ordered = sort_subagents(&items);
        let ids: Vec<&str> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "a-tie",
                "running-new",
                "running-old",
                "done-new",
                "done-old",
                "inactive-new",
                "inactive-old"
            ]
        );
    }

    #[test]
    fn ten_or_fewer_never_collapse() {
        let items: Vec<_> =
            (0..10).map(|index| item(&format!("a{index}"), SessionSubagentStatus::Inactive, index)).collect();
        let list = arrange_subagents(&items, false);
        assert_eq!(list.visible.len(), 10);
        assert!(!list.can_toggle);
        assert!(!list.collapsed);
        assert_eq!(list.hidden_count, 0);
    }

    #[test]
    fn over_ten_collapses_to_first_four_running_and_can_expand() {
        let mut items: Vec<_> =
            (0..12).map(|index| item(&format!("r{index}"), SessionSubagentStatus::Running, index)).collect();
        items.push(item("d1", SessionSubagentStatus::Done, 99));
        let collapsed = arrange_subagents(&items, false);
        assert!(collapsed.collapsed);
        assert!(collapsed.can_toggle);
        assert_eq!(collapsed.visible.len(), 4);
        assert_eq!(collapsed.visible[0].id, "r11");
        assert_eq!(collapsed.visible[3].id, "r8");
        assert_eq!(collapsed.running_count, 12);
        assert_eq!(collapsed.hidden_count, 9);
        let expanded = arrange_subagents(&items, true);
        assert!(!expanded.collapsed);
        assert_eq!(expanded.visible.len(), 13);
        assert_eq!(expanded.hidden_count, 0);
    }

    #[test]
    fn collapsed_with_no_running_shows_only_expand_row() {
        let items: Vec<_> =
            (0..11).map(|index| item(&format!("d{index}"), SessionSubagentStatus::Done, index)).collect();
        let list = arrange_subagents(&items, false);
        assert!(list.visible.is_empty());
        assert_eq!(list.hidden_count, 11);
        assert!(list.can_toggle);
    }

    #[test]
    fn formats_relative_time_and_elapsed() {
        let now = 10 * 86_400_000;
        assert_eq!(relative_time_zh(now, now - 10_000), "刚刚");
        assert_eq!(relative_time_zh(now, now - 5 * 60_000), "5 分钟前");
        assert_eq!(relative_time_zh(now, now - 2 * 3_600_000), "2 小时前");
        assert_eq!(relative_time_zh(now, now - 3 * 86_400_000), "3 天前");
        assert_eq!(elapsed_zh(0, 12_000), "12 秒");
        assert_eq!(elapsed_zh(0, 125_000), "2 分 05 秒");
        assert_eq!(elapsed_zh(0, 3_725_000), "1 小时 02 分");
    }

    #[test]
    fn splits_home_and_non_home_paths() {
        let home = Some("C:\\Users\\me");
        assert_eq!(
            split_home_display("C:\\Users\\me\\projects\\app", home),
            ("app".to_owned(), "~/projects".to_owned(), "C:\\Users\\me\\projects\\app".to_owned())
        );
        assert_eq!(
            split_home_display("C:\\Users\\me", home),
            ("me".to_owned(), "~".to_owned(), "C:\\Users\\me".to_owned())
        );
        assert_eq!(
            split_home_display("D:\\work\\repo", home),
            ("repo".to_owned(), "D:\\work".to_owned(), "D:\\work\\repo".to_owned())
        );
        assert_eq!(split_home_display("D:\\work\\repo\\", None).0, "repo");
    }

    #[test]
    fn breadcrumb_falls_back_when_parent_missing() {
        assert_eq!(
            breadcrumb(Some("重构存储层"), "调研 schema"),
            SessionBreadcrumb {
                parent: Some("重构存储层".to_owned()), child: "调研 schema".to_owned()
            }
        );
        assert_eq!(
            breadcrumb(None, "调研 schema"),
            SessionBreadcrumb { parent: None, child: "调研 schema".to_owned() }
        );
        assert_eq!(breadcrumb(Some("   "), "  ").child, "子智能体");
    }
}
