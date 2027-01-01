//! 可复用 GPUI 文本输入（中文 IME、光标、选择、剪贴板、多行自增高、Enter/Newline 事件与智能列表续写）。
//!
//! 在既有 `just-workbench-ui` 的纯 GPUI 输入实现基础上改写并保持独立，避免 cross-crate 修改。
//! 单行是默认行为（Enter 仍发出 `TextInputEvent::Submitted`，供既有对话框输入沿用）；
//! 聊天 Composer 通过 `with_multiline(true)` + `with_enter_for_newline` / `with_smart_list` 启用多行。

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point,
    prelude::*, px, relative, size,
};
use just_ui::fonts;
use just_ui::theme::{Theme, ThemeMode};

actions!(
    just_chat_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        SubmitInput,
        NewlineInput,
        MenuUp,
        MenuDown,
        MenuTab,
        MenuShiftTab,
        MenuEscape,
    ]
);

const INPUT_CONTEXT: &str = "JustChatTextInput";
/// Element key-context（KeyContext 以空白分隔多个标识符）。
const MENU_CONTEXT: &str = "JustChatTextInput JustChatMenuInput";
/// KeyBinding 的 context 是谓词表达式，必须用 `&&` 组合；直接用空白分隔会在 GPUI 解析时 panic。
const MENU_BINDING_CONTEXT: &str = "JustChatTextInput && JustChatMenuInput";

/// 输入框对外事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    /// 用户按下提交键（非 IME 组合中、没有待提交 marked 文本）。
    Submitted,
    /// 输入框内插入了换行（Enter 换行模式或 Shift+Enter 换行；智能列表续写也算）。
    Newline,
    /// Composer 菜单激活期间消费的菜单键（IME 组合中不产生）。
    MenuKey(crate::composer::ComposerMenuKey),
}

/// UTF-16 范围替换后的纯文本结果（光标为 UTF-8 字节偏移）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEditOutcome {
    /// 新文本。
    pub content: String,
    /// 替换后光标落在插入文本末尾（字节偏移）。
    pub caret: usize,
}

/// UTF-16 偏移 → UTF-8 字节偏移（越界/落在代理对中间时收敛到前一个字符边界）。
pub fn utf16_to_byte_index(text: &str, utf16_offset: usize) -> usize {
    let mut utf16_count = 0usize;
    for (byte_index, ch) in text.char_indices() {
        if utf16_count >= utf16_offset {
            return byte_index;
        }
        let next = utf16_count + ch.len_utf16();
        if next > utf16_offset {
            return byte_index;
        }
        utf16_count = next;
    }
    text.len()
}

/// UTF-8 字节偏移 → UTF-16 偏移。
pub fn byte_to_utf16_index(text: &str, byte_offset: usize) -> usize {
    let mut byte = byte_offset.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].encode_utf16().count()
}

/// 纯函数：按 UTF-16 范围替换文本（与 GPUI EntityInputHandler 坐标一致）。
pub fn replace_utf16_range(
    content: &str,
    range_utf16: Range<usize>,
    new_text: &str,
    multiline: bool,
) -> TextEditOutcome {
    let start = utf16_to_byte_index(content, range_utf16.start);
    let end = utf16_to_byte_index(content, range_utf16.end).max(start);
    let inserted =
        if multiline { new_text.replace("\r\n", "\n").replace('\r', "\n") } else { single_line(new_text) };
    let mut next = String::with_capacity(content.len() - (end - start) + inserted.len());
    next.push_str(&content[..start]);
    next.push_str(&inserted);
    next.push_str(&content[end..]);
    TextEditOutcome { content: next, caret: start + inserted.len() }
}

/// 可见行窗口首行（滚动到光标所在逻辑行）。
pub fn visible_first_line(total_lines: usize, cursor_line: usize, max_lines: usize) -> usize {
    let max_lines = max_lines.max(1);
    if total_lines > max_lines {
        cursor_line.min(total_lines.saturating_sub(1)).saturating_sub(max_lines - 1)
    } else {
        0
    }
}

/// 智能列表续写：当光标位于列表项行末时，返回 `(新内容, 新光标字节偏移)`。
///
/// 支持无序 `- ` `* ` `+ `、有序 `1. ` `1) `、任务 `- [ ] ` `- [x] `。
/// 非列表行返回 `None`；空列表项再按换行时移除该行标记（退出列表，不再续写）。
pub fn smart_list_newline(content: &str, cursor: usize) -> Option<(String, usize)> {
    if cursor > content.len() || !content.is_char_boundary(cursor) {
        return None;
    }
    let rest_of_line = content[cursor..].split('\n').next().unwrap_or("");
    if !rest_of_line.is_empty() {
        return None;
    }
    let before = &content[..cursor];
    let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let line = &before[line_start..];
    let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = &line[..indent_len];
    let body = &line[indent_len..];
    let next_marker = next_list_marker(body)?;
    match next_marker {
        ListNext::End => {
            // 空列表项：移除整行标记（保留前置换行），光标落在该行行首。
            let mut next = String::with_capacity(content.len());
            next.push_str(&content[..line_start]);
            next.push_str(&content[cursor..]);
            Some((next, line_start))
        }
        ListNext::Marker(marker) => {
            let inserted = format!("\n{indent}{marker}");
            let mut next = String::with_capacity(content.len() + inserted.len());
            next.push_str(&content[..cursor]);
            next.push_str(&inserted);
            next.push_str(&content[cursor..]);
            Some((next, cursor + inserted.len()))
        }
    }
}

/// 直接插入换行（可选智能列表）的纯函数版本；测试与 `insert_newline` 共用。
pub fn apply_newline_edit(content: &str, cursor: usize, smart_list: bool) -> (String, usize) {
    if smart_list {
        if let Some(edit) = smart_list_newline(content, cursor) {
            return edit;
        }
    }
    let mut next = String::with_capacity(content.len() + 1);
    next.push_str(&content[..cursor]);
    next.push('\n');
    next.push_str(&content[cursor..]);
    (next, cursor + 1)
}

enum ListNext {
    Marker(String),
    End,
}

/// 解析一行（游标前的文本）的列表标记并给出下一项标记；空项返回 `End`。
fn next_list_marker(body: &str) -> Option<ListNext> {
    // 任务列表：`- [ ] ` / `- [x] ` / `* [ ] ` / `+ [x] `
    let mut chars = body.chars();
    if let Some(bullet @ ('-' | '*' | '+')) = chars.next() {
        let after_bullet = &body[bullet.len_utf8()..];
        if let Some(rest) = after_bullet.strip_prefix(" [") {
            let mut rest_chars = rest.chars();
            if let (Some(state), Some(']'), Some(' ')) =
                (rest_chars.next(), rest_chars.next(), rest_chars.next())
            {
                if matches!(state, ' ' | 'x' | 'X') {
                    let item_text = &rest[state.len_utf8() + 2..];
                    return Some(if item_text.trim().is_empty() {
                        ListNext::End
                    } else {
                        ListNext::Marker(format!("{bullet} [ ] "))
                    });
                }
            }
        }
        if let Some(item_text) = after_bullet.strip_prefix(' ') {
            return Some(if item_text.trim().is_empty() {
                ListNext::End
            } else {
                ListNext::Marker(format!("{bullet} "))
            });
        }
        return None;
    }
    // 有序列表：`1. ` / `1) `（任意位数数字）
    let digits_len = body.chars().take_while(|character| character.is_ascii_digit()).count();
    if digits_len > 0 {
        let number_text = &body[..digits_len];
        let after = &body[digits_len..];
        let mut after_chars = after.chars();
        if let Some(delim @ ('.' | ')')) = after_chars.next() {
            if let Some(item_text) = after[delim.len_utf8()..].strip_prefix(' ') {
                let number: u64 = number_text.parse().unwrap_or(0);
                return Some(if item_text.trim().is_empty() {
                    ListNext::End
                } else {
                    ListNext::Marker(format!("{}{} ", number.saturating_add(1), delim))
                });
            }
        }
    }
    None
}

/// 按下 Enter / Shift+Enter 时输入框应执行的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterAction {
    /// 发出 `TextInputEvent::Submitted`（发送/提交）。
    Submit,
    /// 插入换行（触发智能列表续写）并发出 `TextInputEvent::Newline`。
    Newline,
}

/// 纯函数：决定 Enter / Shift+Enter 的动作（单一事实来源，供 `submit` / `newline_input` 使用）。
///
/// - 单行输入：Enter → 提交；Shift+Enter → 忽略（保持旧行为）。
/// - 多行 + `enter_for_newline = true`（默认）：Enter → 换行，Shift+Enter → 提交。
/// - 多行 + `enter_for_newline = false`：Enter → 提交，Shift+Enter → 换行。
pub fn resolve_enter_action(
    multiline: bool,
    enter_for_newline: bool,
    shift_enter: bool,
) -> Option<EnterAction> {
    if !multiline {
        return if shift_enter { None } else { Some(EnterAction::Submit) };
    }
    let newline = if shift_enter { !enter_for_newline } else { enter_for_newline };
    Some(if newline { EnterAction::Newline } else { EnterAction::Submit })
}

/// 可嵌入任意 GPUI 视图的文本输入实体（默认单行；可启用多行自增高与 Enter 换行）。
pub struct TextInput {
    element_id: SharedString,
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    theme: ThemeMode,
    framed: bool,
    multiline: bool,
    enter_for_newline: bool,
    smart_list: bool,
    max_lines: usize,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<ShapedLine>,
    last_first_line: usize,
    last_line_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    /// 鼠标拖选锚点（按下时的字符偏移）；`None` 表示未处于鼠标拖选状态。
    drag_anchor: Option<usize>,
    /// Composer 菜单激活状态：用于把 Enter/上下/Tab/Esc 仲裁给菜单并切换菜单键上下文。
    menu_active: bool,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    /// 新建单行输入框；`element_id` 在同一个窗口中应唯一。
    /// 默认保持旧行为：Enter 发出 `Submitted`，不续写列表。
    pub fn new(
        element_id: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        theme: ThemeMode,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_text_input_keys(cx);
        Self {
            element_id: element_id.into(),
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            theme,
            framed: true,
            multiline: false,
            enter_for_newline: false,
            smart_list: false,
            max_lines: 8,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_first_line: 0,
            last_line_height: px(20.0),
            last_bounds: None,
            drag_anchor: None,
            menu_active: false,
        }
    }

    /// 是否正在用鼠标拖选文本。
    pub fn is_dragging(&self) -> bool {
        self.drag_anchor.is_some()
    }

    /// 是否渲染自带边框/背景（Composer 内嵌时用 `false`）。
    pub fn with_framed(mut self, framed: bool) -> Self {
        self.framed = framed;
        self
    }

    /// 启用/关闭多行输入（按显式换行自增高，最多显示 `max_lines` 行）。
    pub fn with_multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    /// Builder：`true` 为 Enter 换行 / Shift+Enter 提交；`false` 为 Enter 提交 / Shift+Enter 换行。
    pub fn with_enter_for_newline(mut self, enter_for_newline: bool) -> Self {
        self.enter_for_newline = enter_for_newline;
        self
    }

    /// Builder：列表项换行自动续写。
    pub fn with_smart_list(mut self, smart_list: bool) -> Self {
        self.smart_list = smart_list;
        self
    }

    /// 运行时更新 Enter 行为。
    pub fn set_enter_for_newline(&mut self, enter_for_newline: bool, cx: &mut Context<Self>) {
        if self.enter_for_newline != enter_for_newline {
            self.enter_for_newline = enter_for_newline;
            cx.notify();
        }
    }

    /// 运行时更新智能列表续写。
    pub fn set_smart_list(&mut self, smart_list: bool, cx: &mut Context<Self>) {
        if self.smart_list != smart_list {
            self.smart_list = smart_list;
            cx.notify();
        }
    }

    /// 运行时更新最多显示行数（全屏输入可放大）。
    pub fn set_max_lines(&mut self, max_lines: usize, cx: &mut Context<Self>) {
        let max_lines = max_lines.max(1);
        if self.max_lines != max_lines {
            self.max_lines = max_lines;
            cx.notify();
        }
    }

    /// 是否多行输入。
    pub fn multiline(&self) -> bool {
        self.multiline
    }

    /// 当前 Enter 是否换行（而非提交）。
    pub fn enter_for_newline(&self) -> bool {
        self.enter_for_newline
    }

    /// 智能列表续写是否开启。
    pub fn smart_list_enabled(&self) -> bool {
        self.smart_list
    }

    /// 当前文本。
    pub fn content(&self) -> &str {
        self.content.as_ref()
    }

    /// 当前选区（UTF-8 字节范围，GPUI 内部坐标；`start..end` 始终升序）。
    pub fn selection_byte_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// 当前光标（UTF-8 字节偏移；反向选区取起点）。
    pub fn cursor_byte_offset(&self) -> usize {
        self.cursor_offset()
    }

    /// 当前选区（UTF-16 范围，与 GPUI `UTF16Selection` 一致）。
    pub fn selection_utf16(&self) -> Range<usize> {
        let range = self.selected_range.clone();
        byte_to_utf16_index(&self.content, range.start)..byte_to_utf16_index(&self.content, range.end)
    }

    /// 当前光标（UTF-16 偏移，与 GPUI 输入坐标一致）。
    pub fn cursor_utf16(&self) -> usize {
        byte_to_utf16_index(&self.content, self.cursor_offset())
    }

    /// 是否处于 IME 组合输入（存在 marked range）。
    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// IME 组合范围（UTF-16；非组合时为 None）。
    pub fn composing_range_utf16(&self) -> Option<Range<usize>> {
        let range = self.marked_range.as_ref()?;
        Some(byte_to_utf16_index(&self.content, range.start)..byte_to_utf16_index(&self.content, range.end))
    }

    /// 当前选中的文本。
    pub fn selected_text(&self) -> String {
        self.content[self.selected_range.clone()].to_owned()
    }

    /// 菜单是否激活（影响 Enter/上下/Tab/Esc 的仲裁与 GPUI 键上下文）。
    pub fn menu_active(&self) -> bool {
        self.menu_active
    }

    /// 设置菜单激活状态；IME 组合期间即使菜单逻辑打开，键上下文仍会退回普通输入。
    pub fn set_menu_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.menu_active != active {
            self.menu_active = active;
            cx.notify();
        }
    }

    /// 在光标处插入文本（替换当前选区）；IME 组合中会先清理 marked 状态。
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_byte_range(self.selected_range.clone(), text, window, cx);
    }

    /// 按 UTF-16 范围替换文本（与 GPUI EntityInputHandler 坐标一致）。
    pub fn replace_range(
        &mut self,
        range_utf16: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_utf16(&range_utf16);
        self.replace_byte_range(range, text, window, cx);
    }

    /// 通知重绘并让可见行窗口在下次 prepaint 自动滚动到光标。
    pub fn scroll_to_cursor(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn replace_byte_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        let outcome =
            replace_utf16_range(&self.content, self.range_to_utf16(&(start..end)), text, self.multiline);
        self.content = outcome.content.into();
        let cursor = clamp_boundary(&self.content, outcome.caret);
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    /// 切换主题。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// 更新占位文案。
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    fn sanitize(&self, text: &str) -> String {
        if self.multiline { text.replace("\r\n", "\n").replace('\r', "\n") } else { single_line(text) }
    }

    /// 设置文本并把光标移到末尾。
    pub fn set_content(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.content = if self.multiline { self.sanitize(text.as_ref()).into() } else { text };
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    /// 清空文本。
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_content("", window, cx);
    }

    /// 把键盘焦点交给输入框。
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.selected_range.end), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.content.len();
        self.move_to(end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let previous = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == previous {
                return;
            }
            self.select_to(previous, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn submit(&mut self, _: &SubmitInput, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.menu_active {
            cx.emit(TextInputEvent::MenuKey(crate::composer::ComposerMenuKey::Enter));
            cx.notify();
            return;
        }
        self.apply_enter_action(
            resolve_enter_action(self.multiline, self.enter_for_newline, false),
            window,
            cx,
        );
    }

    fn newline_input(&mut self, _: &NewlineInput, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.menu_active {
            cx.emit(TextInputEvent::MenuKey(crate::composer::ComposerMenuKey::Enter));
            cx.notify();
            return;
        }
        self.apply_enter_action(
            resolve_enter_action(self.multiline, self.enter_for_newline, true),
            window,
            cx,
        );
    }

    fn apply_enter_action(
        &mut self,
        action: Option<EnterAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Some(EnterAction::Newline) => self.insert_newline(window, cx),
            Some(EnterAction::Submit) => {
                cx.emit(TextInputEvent::Submitted);
                cx.notify();
            }
            None => {}
        }
    }

    fn menu_up(&mut self, _: &MenuUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.emit_menu_key(crate::composer::ComposerMenuKey::Up, cx);
    }

    fn menu_down(&mut self, _: &MenuDown, _window: &mut Window, cx: &mut Context<Self>) {
        self.emit_menu_key(crate::composer::ComposerMenuKey::Down, cx);
    }

    fn menu_tab(&mut self, _: &MenuTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.emit_menu_key(crate::composer::ComposerMenuKey::Tab, cx);
    }

    fn menu_shift_tab(&mut self, _: &MenuShiftTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.emit_menu_key(crate::composer::ComposerMenuKey::ShiftTab, cx);
    }

    fn menu_escape(&mut self, _: &MenuEscape, _window: &mut Window, cx: &mut Context<Self>) {
        self.emit_menu_key(crate::composer::ComposerMenuKey::Escape, cx);
    }

    fn emit_menu_key(&mut self, key: crate::composer::ComposerMenuKey, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.menu_active {
            cx.emit(TextInputEvent::MenuKey(key));
            cx.notify();
        }
    }

    fn insert_newline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range.clone();
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        let (next, cursor) = if start == end {
            if self.smart_list {
                if let Some(edit) = smart_list_newline(&self.content, start) {
                    edit
                } else {
                    default_newline(&self.content, start, end)
                }
            } else {
                default_newline(&self.content, start, end)
            }
        } else {
            default_newline(&self.content, start, end)
        };
        self.content = next.into();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Newline);
        cx.notify();
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let offset = self.offset_for_point(event.position).unwrap_or_else(|| self.content.len());
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.drag_anchor = Some(offset);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        self.drag_to_point(event.position, window, cx);
    }

    fn on_mouse_up(&mut self, _event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.end_drag(window, cx);
    }

    /// 鼠标拖选：把选择范围从按下锚点扩展到当前指针位置（可在输入框外调用，坐标会被钳制）。
    pub fn drag_to_point(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        let Some(offset) = self.offset_for_point(position) else {
            return;
        };
        if offset >= anchor {
            self.selected_range = anchor..offset;
            self.selection_reversed = false;
        } else {
            self.selected_range = offset..anchor;
            self.selection_reversed = true;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// 结束鼠标拖选。
    pub fn end_drag(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.drag_anchor.take().is_some() {
            cx.notify();
        }
    }

    fn offset_for_point(&self, position: Point<Pixels>) -> Option<usize> {
        if self.content.is_empty() {
            return Some(0);
        }
        let bounds = self.last_bounds?;
        if self.last_lines.is_empty() {
            return Some(self.content.len());
        }
        let line_height = f32::from(self.last_line_height).max(1.0);
        let rel_y = f32::from(position.y - bounds.top()).max(0.0);
        let vis = ((rel_y / line_height).floor() as usize).min(self.last_lines.len() - 1);
        let line = &self.last_lines[vis];
        let x = position.x - bounds.left();
        let col = line.closest_index_for_x(x).min(line.len());
        let logical = self.last_first_line + vis;
        let mut line_start = 0usize;
        for (index, raw) in self.content.split('\n').enumerate() {
            let line_end = line_start + raw.len();
            if index == logical {
                return Some(clamp_boundary(&self.content, line_start + col.min(raw.len())));
            }
            line_start = line_end + 1;
        }
        Some(self.content.len())
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = clamp_boundary(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = clamp_boundary(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for character in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += character.len_utf16();
            utf8_offset += character.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for character in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += character.len_utf8();
            utf16_offset += character.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        let offset = clamp_boundary(&self.content, offset);
        self.content[..offset].char_indices().next_back().map(|(index, _)| index).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let offset = clamp_boundary(&self.content, offset);
        self.content[offset..]
            .chars()
            .next()
            .map(|character| offset + character.len_utf8())
            .unwrap_or(self.content.len())
    }
}

fn default_newline(content: &str, start: usize, end: usize) -> (String, usize) {
    let mut next = String::with_capacity(content.len() + 1);
    next.push_str(&content[..start]);
    next.push('\n');
    next.push_str(&content[end..]);
    (next, start + 1)
}

fn clamp_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn single_line(text: &str) -> String {
    text.chars().filter(|character| *character != '\r' && *character != '\n').collect()
}

fn bind_text_input_keys(cx: &mut App) {
    let context = Some(INPUT_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("enter", SubmitInput, context),
        KeyBinding::new("shift-enter", NewlineInput, context),
        KeyBinding::new("up", MenuUp, Some(MENU_BINDING_CONTEXT)),
        KeyBinding::new("down", MenuDown, Some(MENU_BINDING_CONTEXT)),
        KeyBinding::new("tab", MenuTab, Some(MENU_BINDING_CONTEXT)),
        KeyBinding::new("shift-tab", MenuShiftTab, Some(MENU_BINDING_CONTEXT)),
        KeyBinding::new("escape", MenuEscape, Some(MENU_BINDING_CONTEXT)),
    ]);
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        actual_range.replace(self.range_to_utf16(&(start..end)));
        Some(self.content[start..end].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        let inserted = self.sanitize(new_text);
        let next = format!("{}{}{}", &self.content[..start], inserted, &self.content[end..]);
        let cursor = start + inserted.len();
        self.content = next.into();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        let inserted = single_line(new_text);
        let next = format!("{}{}{}", &self.content[..start], inserted, &self.content[end..]);
        self.content = next.into();
        if inserted.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(start..start + inserted.len());
        }
        let insertion_start_utf16 = self.offset_to_utf16(start);
        let inserted_length_utf16 = inserted.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| start + inserted.len()..start + inserted.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.last_lines.is_empty() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let start = clamp_boundary(&self.content, range.start);
        let end = clamp_boundary(&self.content, range.end).max(start);
        let line_height = self.last_line_height;
        let line_of = |offset: usize| -> (usize, usize) {
            let line_index = self.content[..offset].matches('\n').count();
            let line_start = self.content[..offset].rfind('\n').map(|index| index + 1).unwrap_or(0);
            (line_index, offset - line_start)
        };
        let (start_line, start_col) = line_of(start);
        let (end_line, end_col) = line_of(end);
        let visible_of = |line: usize| line.checked_sub(self.last_first_line);
        let start_vis = visible_of(start_line)?;
        let start_shape = self.last_lines.get(start_vis)?;
        let end_vis = visible_of(end_line).unwrap_or(start_vis);
        let end_shape = self.last_lines.get(end_vis).unwrap_or(start_shape);
        let top = bounds.top() + line_height * start_vis as f32;
        let bottom = bounds.top() + line_height * (end_vis as f32 + 1.0);
        Some(Bounds::from_corners(
            point(bounds.left() + start_shape.x_for_index(start_col.min(start_shape.len())), top),
            point(bounds.left() + end_shape.x_for_index(end_col.min(end_shape.len())), bottom),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.offset_for_point(point).unwrap_or(self.content.len())))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<ShapedLine>,
    first_line: usize,
    line_height: Pixels,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let line_height = window.line_height();
        let visible_lines = {
            let input = self.input.read(cx);
            let total = input.content.split('\n').count().max(1);
            total.min(input.max_lines.max(1)).max(1)
        };
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = (line_height * visible_lines as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let theme = Theme::for_mode(input.theme);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let max_lines = input.max_lines.max(1);
        let line_height = window.line_height();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let base_font = style.font();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), theme.colors.text_muted)
        } else {
            (content.clone(), theme.colors.text_primary)
        };
        let base_run = TextRun {
            len: 0,
            font: base_font.clone(),
            color: text_color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked = input.marked_range.clone();

        // 光标所在逻辑行（用于滚动窗口）。
        let cursor = input.cursor_offset();
        let cursor_line = display_text[..cursor.min(display_text.len())].matches('\n').count();
        let cursor_line_start =
            display_text[..cursor.min(display_text.len())].rfind('\n').map(|index| index + 1).unwrap_or(0);
        let cursor_col = cursor.saturating_sub(cursor_line_start);

        let mut shapes: Vec<ShapedLine> = Vec::new();
        let mut line_start = 0usize;
        for raw_line in display_text.split('\n') {
            let line_end = line_start + raw_line.len();
            let runs: Vec<TextRun> = if content.is_empty() {
                vec![TextRun { len: raw_line.len(), ..base_run.clone() }]
            } else if let Some(marked) = marked.as_ref() {
                let ms = marked.start.max(line_start);
                let me = marked.end.min(line_end);
                if ms < me {
                    let a = ms - line_start;
                    let b = me - line_start;
                    let total = raw_line.len();
                    let mut runs = Vec::new();
                    if a > 0 {
                        runs.push(TextRun { len: a, ..base_run.clone() });
                    }
                    runs.push(TextRun {
                        len: b - a,
                        underline: Some(UnderlineStyle {
                            color: Some(base_run.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..base_run.clone()
                    });
                    if b < total {
                        runs.push(TextRun { len: total - b, ..base_run.clone() });
                    }
                    runs
                } else {
                    vec![TextRun { len: raw_line.len(), ..base_run.clone() }]
                }
            } else {
                vec![TextRun { len: raw_line.len(), ..base_run.clone() }]
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(raw_line.to_owned()),
                font_size,
                &runs,
                None,
            );
            shapes.push(shaped);
            line_start = line_end + 1;
        }

        let first_line = visible_first_line(shapes.len(), cursor_line, max_lines);
        let visible_count = shapes.len().saturating_sub(first_line).min(max_lines);
        let visible_lines: Vec<ShapedLine> = shapes[first_line..first_line + visible_count].to_vec();

        // 光标（相对显示行与列）。
        let cursor_vis = cursor_line.checked_sub(first_line);
        let cursor_quad = cursor_vis.and_then(|vis| {
            let line = visible_lines.get(vis)?;
            let x = line.x_for_index(cursor_col.min(line.len()));
            Some(fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top() + line_height * vis as f32),
                    size(px(2.0), line_height),
                ),
                theme.colors.accent,
            ))
        });

        // 选区（逐可见行）。
        let mut selection = Vec::new();
        if !selected_range.is_empty() {
            let mut start = 0usize;
            for (raw_index, raw_line) in display_text.split('\n').enumerate() {
                let line_end = start + raw_line.len();
                if raw_index >= first_line && raw_index < first_line + visible_count {
                    let s = selected_range.start.max(start);
                    let e = selected_range.end.min(line_end);
                    if s < e {
                        if let Some(line) = shapes.get(raw_index) {
                            let vis = raw_index - first_line;
                            let x1 = line.x_for_index(s - start);
                            let x2 = line.x_for_index(e - start);
                            selection.push(fill(
                                Bounds::from_corners(
                                    point(bounds.left() + x1, bounds.top() + line_height * vis as f32),
                                    point(
                                        bounds.left() + x2,
                                        bounds.top() + line_height * (vis as f32 + 1.0),
                                    ),
                                ),
                                theme.colors.selected,
                            ));
                        }
                    }
                }
                start = line_end + 1;
            }
        }

        PrepaintState { lines: visible_lines, first_line, line_height, cursor: cursor_quad, selection }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        for selection in prepaint.selection.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = prepaint.line_height;
        let first_line = prepaint.first_line;
        for (index, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + line_height * index as f32);
            let _ = line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
        }
        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
        let lines = std::mem::take(&mut prepaint.lines);
        let line_height = prepaint.line_height;
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
            input.last_first_line = first_line;
            input.last_line_height = line_height;
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let focused = self.focus_handle.is_focused(window);
        let base = div()
            .id(self.element_id.clone())
            .flex()
            .when(self.multiline, |el| el.items_start())
            .when(!self.multiline, |el| el.items_center())
            .w_full()
            .when(!self.multiline, |el| el.h(theme.metrics.field))
            .text_color(c.text_primary)
            .text_size(theme.typography.sm)
            .line_height(px(20.0))
            .font(fonts::ui_font());
        let base = if self.framed {
            base.px(theme.spacing.md)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(if focused { c.focus_ring } else { c.border })
                .bg(c.input_background)
        } else {
            base.px(theme.spacing.xs)
        };
        let key_context =
            if self.menu_active && self.marked_range.is_none() { MENU_CONTEXT } else { INPUT_CONTEXT };
        base.key_context(key_context)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::newline_input))
            .on_action(cx.listener(Self::menu_up))
            .on_action(cx.listener(Self::menu_down))
            .on_action(cx.listener(Self::menu_tab))
            .on_action(cx.listener(Self::menu_shift_tab))
            .on_action(cx.listener(Self::menu_escape))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_key_bindings_use_parseable_predicates_and_valid_element_context() {
        // 回归：菜单键位曾把 Element KeyContext 的空白分隔语法直接用作 KeyBinding 谓词，
        // 导致 GUI 启动时 GPUI keymap 解析 `unexpected character 'J'` panic（release 为 BEX64）。
        for key in ["up", "down", "tab", "shift-tab", "escape"] {
            let _ = KeyBinding::new(key, MenuUp, Some(MENU_BINDING_CONTEXT));
        }
        let context = gpui::KeyContext::try_from(MENU_CONTEXT).expect("element key context");
        assert!(context.contains("JustChatTextInput"));
        assert!(context.contains("JustChatMenuInput"));
        let plain = gpui::KeyContext::try_from(INPUT_CONTEXT).expect("input key context");
        assert!(plain.contains("JustChatTextInput"));
    }

    #[test]
    fn smart_list_continues_unordered_ordered_and_task_lists() {
        let first = "- 第一项";
        assert_eq!(
            smart_list_newline(first, first.len()),
            Some(("- 第一项\n- ".to_owned(), "- 第一项\n- ".len()))
        );
        let sub = "  * 子项";
        assert_eq!(
            smart_list_newline(sub, sub.len()),
            Some(("  * 子项\n  * ".to_owned(), "  * 子项\n  * ".len()))
        );
        let ordered_text = "9. 第九项";
        let ordered = smart_list_newline(ordered_text, ordered_text.len()).unwrap();
        assert_eq!(ordered.0, "9. 第九项\n10. ");
        assert_eq!(ordered.1, ordered.0.len());
        let paren_text = "3) 第三项";
        assert_eq!(
            smart_list_newline(paren_text, paren_text.len()),
            Some(("3) 第三项\n4) ".to_owned(), "3) 第三项\n4) ".len()))
        );
        let task_text = "- [x] 已完成";
        let task = smart_list_newline(task_text, task_text.len()).unwrap();
        assert_eq!(task.0, "- [x] 已完成\n- [ ] ");
        assert_eq!(task.1, task.0.len());
        assert_eq!(
            smart_list_newline(task.0.as_str(), task.1),
            Some(("- [x] 已完成\n".to_owned(), "- [x] 已完成\n".len()))
        );
    }

    #[test]
    fn smart_list_exits_on_empty_item_and_leaves_plain_text_alone() {
        assert_eq!(smart_list_newline("- ", 2), Some((String::new(), 0)));
        assert_eq!(smart_list_newline("1. ", 3), Some((String::new(), 0)));
        assert_eq!(smart_list_newline("- [ ] ", 6), Some((String::new(), 0)));
        let nested = "第一行\n- ";
        assert_eq!(smart_list_newline(nested, nested.len()), Some(("第一行\n".to_owned(), "第一行\n".len())));
        assert_eq!(smart_list_newline("普通文本", "普通文本".len()), None);
        assert_eq!(smart_list_newline("- 列表", 2), None, "光标不在行末时不打断用户编辑");
        assert_eq!(
            apply_newline_edit("普通文本", "普通文本".len(), true),
            ("普通文本\n".to_owned(), "普通文本\n".len())
        );
        let item = "- 项";
        assert_eq!(apply_newline_edit(item, item.len(), false), ("- 项\n".to_owned(), "- 项\n".len()));
    }

    #[test]
    fn newline_edit_uses_smart_list_only_when_enabled() {
        let (content, cursor) = apply_newline_edit("- 甲", "- 甲".len(), true);
        assert_eq!(content, "- 甲\n- ");
        assert_eq!(cursor, content.len());
        let (content, cursor) = apply_newline_edit("- 甲", "- 甲".len(), false);
        assert_eq!(content, "- 甲\n");
        assert_eq!(cursor, "- 甲\n".len());
    }

    #[test]
    fn enter_and_shift_enter_map_to_submit_or_newline_per_preference() {
        use EnterAction::{Newline, Submit};
        // 默认（Enter 换行 / Shift+Enter 发送）。
        assert_eq!(resolve_enter_action(true, true, false), Some(Newline));
        assert_eq!(resolve_enter_action(true, true, true), Some(Submit));
        // 传统（Enter 发送 / Shift+Enter 换行）。
        assert_eq!(resolve_enter_action(true, false, false), Some(Submit));
        assert_eq!(resolve_enter_action(true, false, true), Some(Newline));
        // 单行输入保持旧行为：Enter 提交，Shift+Enter 忽略。
        assert_eq!(resolve_enter_action(false, false, false), Some(Submit));
        assert_eq!(resolve_enter_action(false, false, true), None);
        assert_eq!(resolve_enter_action(false, true, false), Some(Submit));
        assert_eq!(resolve_enter_action(false, true, true), None);
        // Newline 与 Submitted 是两个不同事件。
        assert_ne!(TextInputEvent::Newline, TextInputEvent::Submitted);
        assert_ne!(
            TextInputEvent::MenuKey(crate::composer::ComposerMenuKey::Enter),
            TextInputEvent::Submitted
        );
    }

    #[test]
    fn utf16_replace_handles_chinese_and_emoji_offsets() {
        // "a中😀b" 的 UTF-16 下标：a=0, 中=1..2, 😀=2..4, b=4..5。
        let outcome = replace_utf16_range("a中😀b", 1..4, "文字", true);
        assert_eq!(outcome.content, "a文字b");
        assert_eq!(outcome.caret, "a文字".len());
        let outcome = replace_utf16_range("a中😀b", 2..3, "X", true);
        assert_eq!(outcome.content, "a中X😀b", "结束偏移落在代理对中间时收敛到字符起点，范围坍缩为插入");
        let outcome = replace_utf16_range("a中😀b", 2..4, "X", true);
        assert_eq!(outcome.content, "a中Xb", "完整覆盖代理对时删除整个 emoji");
        assert_eq!(utf16_to_byte_index("a中😀b", 4), 8);
        assert_eq!(byte_to_utf16_index("a中😀b", 8), 4);
        let single = replace_utf16_range("a中b", 0..1, "x\ny", false);
        assert_eq!(single.content, "xy中b");
        let multi = replace_utf16_range("a中b", 0..1, "x\r\ny", true);
        assert_eq!(multi.content, "x\ny中b");
    }

    #[test]
    fn scroll_window_keeps_cursor_line_visible() {
        assert_eq!(visible_first_line(3, 2, 8), 0);
        assert_eq!(visible_first_line(10, 0, 4), 0);
        assert_eq!(visible_first_line(10, 3, 4), 0);
        assert_eq!(visible_first_line(10, 4, 4), 1);
        assert_eq!(visible_first_line(10, 9, 4), 6);
        assert_eq!(visible_first_line(10, 99, 4), 6);
        assert_eq!(visible_first_line(10, 5, 0), 5);
    }
}
