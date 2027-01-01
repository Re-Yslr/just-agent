//! 可复用的 GPUI 文本输入框（支持中文输入法、光标、选择、复制/粘贴与基本编辑键；可选多行）。
//! 仅在内容发生用户编辑时回调 on_change；程序化 set_content 不触发回调，避免回环。

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, PaintQuad, Pixels, Point, ScrollEvent, ShapedLine, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use just_ui::fonts;
use just_ui::theme::{Theme, ThemeMode};

actions!(
    just_settings_input,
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
        Newline
    ]
);

const INPUT_CONTEXT: &str = "JustSettingsTextInput";
const MULTILINE_INPUT_CONTEXT: &str = "JustSettingsMultilineInput";

pub(crate) type ChangeCallback = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;

pub(crate) struct SettingsTextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    theme: ThemeMode,
    multiline: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<ShapedLine>,
    on_change: Option<ChangeCallback>,
    scroll_x: Pixels,
    scroll_y: Pixels,
    max_scroll_x: Pixels,
    max_scroll_y: Pixels,
    scroll_to_cursor: bool,
}

impl SettingsTextInput {
    pub(crate) fn new(
        placeholder: impl Into<SharedString>,
        theme: ThemeMode,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_text_input_keys(cx, multiline);
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            theme,
            multiline,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            on_change: None,
            scroll_x: px(0.0),
            scroll_y: px(0.0),
            max_scroll_x: px(0.0),
            max_scroll_y: px(0.0),
            scroll_to_cursor: true,
        }
    }

    pub(crate) fn set_on_change(&mut self, callback: ChangeCallback) {
        self.on_change = Some(callback);
    }

    pub(crate) fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub(crate) fn set_content(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.content = text.into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = px(0.0);
        self.scroll_y = px(0.0);
        self.scroll_to_cursor = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn notify_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(callback) = self.on_change.as_ref() {
            callback(&self.content, window, cx);
        }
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

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn on_mouse_down(&mut self, _event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.scroll_to_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = clamp_boundary(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.scroll_to_cursor = true;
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
        self.scroll_to_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        let (delta_x, delta_y) = if self.multiline {
            (delta.x, delta.y)
        } else if delta.x != px(0.0) {
            (delta.x, px(0.0))
        } else {
            (delta.y, px(0.0))
        };
        let next_x = (self.scroll_x - delta_x).clamp(px(0.0), self.max_scroll_x);
        let next_y = (self.scroll_y - delta_y).clamp(px(0.0), self.max_scroll_y);
        if next_x != self.scroll_x || next_y != self.scroll_y {
            self.scroll_x = next_x;
            self.scroll_y = next_y;
            self.scroll_to_cursor = false;
            cx.stop_propagation();
            cx.notify();
        }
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

fn clamp_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn normalize_inserted(text: &str, multiline: bool) -> String {
    if multiline {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.chars().filter(|character| *character != '\r' && *character != '\n').collect()
    }
}

fn bind_text_input_keys(cx: &mut App, multiline: bool) {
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
    ]);
    if multiline {
        let context = Some(MULTILINE_INPUT_CONTEXT);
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
            KeyBinding::new("enter", Newline, context),
            KeyBinding::new("shift-enter", Newline, context),
        ]);
    }
}

impl EntityInputHandler for SettingsTextInput {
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
        self.scroll_to_cursor = true;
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
        let inserted = normalize_inserted(new_text, self.multiline);
        let next = format!("{}{}{}", &self.content[..start], inserted, &self.content[end..]);
        let cursor = start + inserted.len();
        self.content = next.into();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_to_cursor = true;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_changed(window, cx);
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
        let inserted = normalize_inserted(new_text, self.multiline);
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
        self.scroll_to_cursor = true;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_changed(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let text: &str =
            if self.content.is_empty() { self.placeholder.as_ref() } else { self.content.as_ref() };
        let range = self.range_from_utf16(&range_utf16);
        let start = clamp_boundary(text, range.start);
        let end = clamp_boundary(text, range.end).max(start);
        let (line_index, start_col) = locate_offset(text, start);
        let line = self.last_lines.get(line_index)?;
        let line_height = window.line_height();
        let line_top = bounds.top() + line_height * line_index as f32 - self.scroll_y;
        let x_start = line.x_for_index(start_col.min(line.text.len()));
        let x_end = if locate_offset(text, end).0 == line_index {
            line.x_for_index(locate_offset(text, end).1.min(line.text.len()))
        } else {
            line.x_for_index(line.text.len())
        };
        Some(Bounds::from_corners(
            point(bounds.left() + x_start - self.scroll_x, line_top),
            point(bounds.left() + x_end - self.scroll_x, line_top + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.content.len()))
    }
}

fn line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            ranges.push((start, index));
            start = index + 1;
        }
    }
    ranges.push((start, text.len()));
    ranges
}

fn locate_offset(text: &str, offset: usize) -> (usize, usize) {
    let offset = clamp_boundary(text, offset);
    let mut line = 0usize;
    let mut line_start = 0usize;
    for (index, character) in text.char_indices() {
        if index >= offset {
            break;
        }
        if character == '\n' {
            line += 1;
            line_start = index + 1;
        }
    }
    (line, offset.saturating_sub(line_start))
}

fn runs_for_line(
    line_len: usize,
    line_start: usize,
    marked: Option<&Range<usize>>,
    base: &TextRun,
) -> Vec<TextRun> {
    if line_len == 0 {
        return Vec::new();
    }
    let Some(marked) = marked else {
        return vec![TextRun { len: line_len, ..base.clone() }];
    };
    let line_end = line_start + line_len;
    let start = marked.start.min(line_end).max(line_start).saturating_sub(line_start);
    let end = marked.end.min(line_end).max(line_start).saturating_sub(line_start);
    if start >= end {
        return vec![TextRun { len: line_len, ..base.clone() }];
    }
    let mut runs = Vec::new();
    if start > 0 {
        runs.push(TextRun { len: start, ..base.clone() });
    }
    runs.push(TextRun {
        len: end - start,
        underline: Some(UnderlineStyle { color: Some(base.color), thickness: px(1.0), wavy: false }),
        ..base.clone()
    });
    if end < line_len {
        runs.push(TextRun { len: line_len - end, ..base.clone() });
    }
    runs
}

struct TextElement {
    input: Entity<SettingsTextInput>,
}

struct PrepaintState {
    lines: Vec<ShapedLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scroll_x: Pixels,
    scroll_y: Pixels,
    visible_start: usize,
    visible_end: usize,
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
        let multiline = self.input.read(cx).multiline;
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        let line_height = window.line_height();
        // 多行输入填满父容器的可视区域，内容通过滚动偏移呈现，不能按内容行数撑高。
        style.size.height = if multiline { relative(1.0).into() } else { line_height.into() };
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
        let (
            multiline,
            theme,
            content,
            selected_range,
            cursor,
            marked_range,
            mut scroll_x,
            mut scroll_y,
            scroll_to_cursor,
        ) = {
            let input = self.input.read(cx);
            (
                input.multiline,
                Theme::for_mode(input.theme),
                input.content.clone(),
                input.selected_range.clone(),
                input.cursor_offset().min(input.content.len()),
                input.marked_range.clone(),
                input.scroll_x,
                input.scroll_y,
                input.scroll_to_cursor,
            )
        };
        let style = window.text_style();
        let text_color = if content.is_empty() { theme.colors.text_muted } else { theme.colors.text_primary };
        let display_text: SharedString =
            if content.is_empty() { self.input.read(cx).placeholder.clone() } else { content.clone() };
        let display_str = display_text.as_ref();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let ranges = line_ranges(display_str);
        let mut lines = Vec::with_capacity(ranges.len());
        for (start, end) in &ranges {
            let line_text: SharedString = display_str[*start..*end].to_owned().into();
            let runs = runs_for_line(line_text.len(), *start, marked_range.as_ref(), &base_run);
            lines.push(window.text_system().shape_line(line_text, font_size, &runs, None));
        }
        let line_height = window.line_height();
        let viewport_width = bounds.size.width;
        let viewport_height = if multiline { bounds.size.height } else { line_height };
        let total_height = line_height * lines.len() as f32;
        let max_scroll_y = if multiline { (total_height - viewport_height).max(px(0.0)) } else { px(0.0) };
        let max_line_width = lines.iter().map(|line| line.width()).max().unwrap_or(px(0.0));
        let max_scroll_x = (max_line_width + px(2.0) - viewport_width).max(px(0.0));
        let (cursor_line, cursor_column) = locate_offset(display_str, cursor);
        let cursor_line = cursor_line.min(lines.len().saturating_sub(1));
        let cursor_x = lines
            .get(cursor_line)
            .map(|line| line.x_for_index(cursor_column.min(line.text.len())))
            .unwrap_or(px(0.0));
        let cursor_top = line_height * cursor_line as f32;
        if scroll_to_cursor {
            if multiline {
                if cursor_top < scroll_y {
                    scroll_y = cursor_top;
                }
                if cursor_top + line_height > scroll_y + viewport_height {
                    scroll_y = cursor_top + line_height - viewport_height;
                }
            }
            if cursor_x < scroll_x {
                scroll_x = cursor_x;
            }
            if cursor_x + px(2.0) > scroll_x + viewport_width {
                scroll_x = cursor_x + px(2.0) - viewport_width;
            }
        }
        scroll_x = scroll_x.clamp(px(0.0), max_scroll_x);
        scroll_y = scroll_y.clamp(px(0.0), max_scroll_y);
        self.input.update(cx, |input, _cx| {
            input.scroll_x = scroll_x;
            input.scroll_y = scroll_y;
            input.max_scroll_x = max_scroll_x;
            input.max_scroll_y = max_scroll_y;
            input.scroll_to_cursor = false;
        });
        let visible_start = ((scroll_y / line_height).floor() as usize).min(lines.len().saturating_sub(1));
        let visible_end = (((scroll_y + viewport_height) / line_height).ceil() as usize)
            .min(lines.len())
            .max(visible_start + 1);
        let mut selections = Vec::new();
        let mut cursor_quad = None;
        if selected_range.is_empty() {
            if lines.get(cursor_line).is_some() {
                cursor_quad = Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_x - scroll_x, bounds.top() + cursor_top - scroll_y),
                        size(px(2.0), line_height),
                    ),
                    theme.colors.accent,
                ));
            }
        } else {
            let selection_start = selected_range.start.min(display_text.len());
            let selection_end = selected_range.end.min(display_text.len());
            for (index, line) in lines.iter().enumerate() {
                let (line_start, line_end) = ranges[index];
                let from = selection_start.max(line_start);
                let to = selection_end.min(line_end);
                if from < to {
                    let x1 = line.x_for_index(from - line_start);
                    let x2 = line.x_for_index(to - line_start);
                    let top = bounds.top() + line_height * index as f32 - scroll_y;
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left() + x1 - scroll_x, top),
                            point(bounds.left() + x2 - scroll_x, top + line_height),
                        ),
                        theme.colors.selected,
                    ));
                }
            }
        }
        PrepaintState {
            lines,
            cursor: cursor_quad,
            selections,
            scroll_x,
            scroll_y,
            visible_start,
            visible_end,
        }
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
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = window.line_height();
        for (index, line) in prepaint
            .lines
            .iter()
            .enumerate()
            .skip(prepaint.visible_start)
            .take(prepaint.visible_end.saturating_sub(prepaint.visible_start))
        {
            let origin = point(
                bounds.left() - prepaint.scroll_x,
                bounds.top() + line_height * index as f32 - prepaint.scroll_y,
            );
            let _ = line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
        }
        let focused = focus_handle.is_focused(window);
        if focused {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
        });
    }
}

impl Render for SettingsTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let focused = self.focus_handle.is_focused(window);
        let multiline = self.multiline;
        let context = if multiline { MULTILINE_INPUT_CONTEXT } else { INPUT_CONTEXT };
        let debug_label = if multiline { "settings-multiline-input" } else { "settings-text-input" };
        let aria_label = if multiline { "多行文本输入" } else { "文本输入" };
        let mut container = div()
            .id(if multiline { "just-settings-multiline-input" } else { "just-settings-text-input" })
            .debug_selector(move || debug_label.to_string())
            .aria_label(aria_label)
            .flex()
            .w_full()
            .px(theme.spacing.md)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if focused { c.focus_ring } else { c.border })
            .bg(c.input_background)
            .text_color(c.text_primary)
            .text_size(theme.typography.sm)
            .line_height(px(20.0))
            .font(fonts::ui_font())
            .key_context(context)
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
            .on_action(cx.listener(Self::newline))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down));
        if multiline {
            container = container.h(px(140.0)).items_start().py(theme.spacing.sm).overflow_hidden();
        } else {
            container = container.h(theme.metrics.field).items_center().overflow_hidden();
        }
        container.child(TextElement { input: cx.entity() })
    }
}

impl Focusable for SettingsTextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;

    use gpui::{
        App, Bounds, Entity, Modifiers, QuitMode, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
        WindowBounds, WindowOptions, point, px, size,
    };

    use super::*;

    struct Harness {
        multiline: Entity<SettingsTextInput>,
        single: Entity<SettingsTextInput>,
    }

    impl Render for Harness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .w(px(360.0))
                .gap(px(8.0))
                .child(self.multiline.clone())
                .child(self.single.clone())
        }
    }

    fn draw(window: &mut Window, cx: &mut App) {
        window.refresh();
        window.draw(cx).clear(cx);
    }

    fn wheel(delta_y: f32, delta_x: f32) -> ScrollEvent {
        ScrollEvent {
            position: point(px(10.0), px(10.0)),
            delta: ScrollDelta::Lines(point(delta_x, delta_y)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::default(),
            source: ScrollSource::Pointer,
        }
    }

    fn run_input_checks(harness: &Entity<Harness>, window: &mut Window, cx: &mut App) {
        let (multiline, single) =
            harness.update(cx, |harness, _| (harness.multiline.clone(), harness.single.clone()));

        // 约 20,000 字、200 行的中文长文本（对应提示词正文上限附近）。
        let mut long_multi = String::new();
        for index in 0..200 {
            if index > 0 {
                long_multi.push('\n');
            }
            let prefix = format!("{index:03} ");
            long_multi.push_str(&prefix);
            long_multi.extend(std::iter::repeat_n('文', 95));
        }
        long_multi.push('。');
        assert_eq!(long_multi.chars().count(), 20_000);
        assert_eq!(long_multi.lines().count(), 200);

        multiline.update(cx, |input, cx| input.set_content(long_multi.clone(), window, cx));
        draw(window, cx);
        let multi_initial = multiline.read_with(cx, |input, _| {
            (
                input.scroll_y,
                input.max_scroll_y,
                input.scroll_x,
                input.scroll_to_cursor,
                input.last_lines.len(),
            )
        });
        assert_eq!(multi_initial.4, 200, "all multiline lines shaped");
        assert!(multi_initial.1 > px(0.0), "long multiline content must be scrollable");
        assert_eq!(multi_initial.0, multi_initial.1, "cursor at end scrolls into view");
        assert!(!multi_initial.3, "cursor follow consumed after prepaint");

        // 滚轮向上：偏移减少并保持（不会因光标仍在末尾而被拉回）。
        multiline.update(cx, |input, cx| input.on_scroll(&wheel(3.0, 0.0), window, cx));
        let after_up = multiline.read_with(cx, |input, _| input.scroll_y);
        assert!(after_up < multi_initial.0, "wheel up should decrease scroll_y");
        assert!(after_up >= px(0.0));
        draw(window, cx);
        let after_redraw = multiline.read_with(cx, |input, _| input.scroll_y);
        assert_eq!(after_redraw, after_up, "wheel scroll must persist across redraw");

        // 滚轮向下越界：夹到下界；再向上越界：夹到 0。
        multiline.update(cx, |input, cx| input.on_scroll(&wheel(-100_000.0, 0.0), window, cx));
        let at_bottom = multiline.read_with(cx, |input, _| input.scroll_y);
        assert_eq!(at_bottom, multi_initial.1);
        multiline.update(cx, |input, cx| input.on_scroll(&wheel(100_000.0, 0.0), window, cx));
        assert_eq!(multiline.read_with(cx, |input, _| input.scroll_y), px(0.0));

        // 光标保持可见：偏移回顶部后移动到文末，重绘应滚动到底部。
        let end = long_multi.len();
        multiline.update(cx, |input, cx| {
            input.scroll_y = px(0.0);
            input.move_to(end, window, cx);
        });
        draw(window, cx);
        assert_eq!(multiline.read_with(cx, |input, _| input.scroll_y), multi_initial.1);

        // 单行长 URL/baseURL：必须可横向滚动并裁剪在单行框内。
        let long_single = format!("https://api.example.com/v1/{}", "a".repeat(600));
        single.update(cx, |input, cx| input.set_content(long_single.clone(), window, cx));
        draw(window, cx);
        let single_initial = single.read_with(cx, |input, _| {
            (
                input.scroll_x,
                input.max_scroll_x,
                input.scroll_y,
                input.scroll_to_cursor,
                input.last_lines.len(),
            )
        });
        assert_eq!(single_initial.4, 1, "single-line input shapes exactly one line");
        assert!(single_initial.1 > px(0.0), "long single line must be horizontally scrollable");
        assert_eq!(single_initial.0, single_initial.1, "cursor at end scrolls horizontally into view");
        assert_eq!(single_initial.2, px(0.0), "single-line input never scrolls vertically");

        single.update(cx, |input, cx| input.on_scroll(&wheel(0.0, 3.0), window, cx));
        let after_left = single.read_with(cx, |input, _| input.scroll_x);
        assert!(after_left < single_initial.0, "horizontal wheel scroll should decrease scroll_x");
        single.update(cx, |input, cx| input.on_scroll(&wheel(-100_000.0, 0.0), window, cx));
        assert_eq!(single.read_with(cx, |input, _| input.scroll_x), single_initial.1);
        single.update(cx, |input, cx| {
            input.scroll_x = px(0.0);
            input.move_to(0, window, cx);
        });
        draw(window, cx);
        assert_eq!(single.read_with(cx, |input, _| input.scroll_x), px(0.0));
    }

    #[test]
    fn long_text_scrolls_inside_input_and_keeps_cursor_visible() {
        let outcome: Rc<RefCell<Option<std::thread::Result<()>>>> = Rc::new(RefCell::new(None));
        let outcome_for_app = outcome.clone();
        gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
            let outcome_for_window = outcome_for_app.clone();
            let bounds = Bounds::centered(None, size(px(420.0), px(400.0)), cx);
            let task = cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
                move |window, cx| {
                    let harness = cx.new(|cx| Harness {
                        multiline: cx.new(|cx| SettingsTextInput::new("多行占位", ThemeMode::Dark, true, cx)),
                        single: cx.new(|cx| SettingsTextInput::new("单行占位", ThemeMode::Dark, false, cx)),
                    });
                    let harness_for_callback = harness.clone();
                    window.on_next_frame(move |window, cx| {
                        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            run_input_checks(&harness_for_callback, window, cx);
                        }));
                        *outcome_for_window.borrow_mut() = Some(result);
                        cx.quit();
                    });
                    window.refresh();
                    harness
                },
            );
            task.detach_and_log_err(cx);
            cx.refresh_windows();
        });
        match outcome.borrow_mut().take() {
            Some(Ok(())) => {}
            Some(Err(payload)) => std::panic::resume_unwind(payload),
            None => panic!("text input scroll test did not run"),
        }
    }
}
