//! Ô nhập nhiều dòng (TASKS_RUST R7.04): khung sửa đoạn trên trang. Chữ tự xuống dòng theo bề rộng khung,
//! Enter là xuống dòng cứng (`\n`, D62), Ctrl+Enter phát `Commit`, Esc phát `Cancel`. Lên/xuống đi theo hàng
//! đã dàn. IME đi qua `EntityInputHandler` như `TextInput`.
//!
//! Dùng lại `TextBuffer` (vị trí là byte UTF-8) và các action của `text_input` trong ngữ cảnh phím
//! `TextArea`, nên ô một dòng không bị ảnh hưởng. Tính toán vị trí thuần nằm ở `text_area_layout`.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    Render, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, size,
};

use crate::text_area_layout::{
    hard_line_range, hard_line_starts, locate, normalize_newlines, selection_rects,
};
use crate::text_buffer::TextBuffer;
use crate::text_input::{
    Backspace, Cancel, Commit, Copy, Cut, Delete, End, Home, Left, Paste, Right, SaveDocument,
    SelectAll, SelectLeft, SelectRight, TextInputEvent,
};

actions!(
    text_area,
    [
        Up, Down, SelectUp, SelectDown, Newline, DocStart, DocEnd, SelectHome, SelectEnd, KeepInBox
    ]
);

const CONTEXT: &str = "TextArea";

/// Gắn phím cho ô nhiều dòng. Gọi một lần khi khởi động app (cùng `text_input::bind_keys`).
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        // Giữ PageUp/PageDown trong ô, không cuộn viewer phía sau.
        KeyBinding::new("pageup", DocStart, c),
        KeyBinding::new("pagedown", DocEnd, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("ctrl-enter", Commit, c),
        // Ctrl+S trong khung: ghi khung rồi lưu tài liệu (D116; bản Electron chỉ ghi, phải Ctrl+S lần nữa).
        // Ctrl+Z/Y không đi ra hoàn tác của tài liệu khi khung đang mở.
        KeyBinding::new("ctrl-s", SaveDocument, c),
        KeyBinding::new("ctrl-z", KeepInBox, c),
        KeyBinding::new("ctrl-y", KeepInBox, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("escape", Cancel, c),
    ]);
}

pub struct TextArea {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    /// Hàng đã dàn lần vẽ trước (một phần tử mỗi dòng cứng) và khung của chúng.
    last_lines: Vec<WrappedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    is_selecting: bool,
    font_px: f32,
    /// Bề rộng dàn chữ (px), theo bề rộng đoạn trên trang.
    wrap_width: Option<f32>,
    /// Cột mong muốn khi đi lên/xuống liên tiếp (px từ lề trái).
    goal_x: Option<Pixels>,
    blink: bool,
    last_activity: std::time::Instant,
    blink_task: Option<gpui::Task<()>>,
}

impl EventEmitter<TextInputEvent> for TextArea {}

impl TextArea {
    pub fn new(cx: &mut Context<Self>) -> Self {
        TextArea {
            focus_handle: cx.focus_handle(),
            buffer: TextBuffer::new(""),
            last_lines: Vec::new(),
            last_bounds: None,
            last_line_height: px(16.0),
            is_selecting: false,
            font_px: chef_theme::shared::TEXT_MD,
            wrap_width: None,
            goal_x: None,
            blink: false,
            last_activity: std::time::Instant::now(),
            blink_task: None,
        }
    }

    /// Đặt nội dung và chọn theo chỉ số ký tự (neo, con trỏ). Không phát sự kiện Changed.
    pub fn set_text_selected(
        &mut self,
        text: &str,
        anchor: usize,
        caret: usize,
        cx: &mut Context<Self>,
    ) {
        self.buffer.zeroize_content();
        self.buffer = TextBuffer::new(text);
        self.buffer.select_chars(anchor, caret);
        self.goal_x = None;
        self.touch();
        cx.notify();
    }

    pub fn selected_chars(&self) -> (usize, usize) {
        self.buffer.selected_chars()
    }

    pub fn text(&self) -> &str {
        self.buffer.content()
    }

    /// Cỡ chữ (px) và bề rộng dàn chữ (px). Không đổi thì không vẽ lại.
    pub fn set_metrics(&mut self, font_px: f32, wrap_width: Option<f32>, cx: &mut Context<Self>) {
        if self.font_px != font_px || self.wrap_width != wrap_width {
            self.font_px = font_px;
            self.wrap_width = wrap_width;
            cx.notify();
        }
    }

    /// Số hàng đã dàn ở lần vẽ trước (kênh debug, E2E).
    pub fn rows(&self) -> usize {
        self.last_lines
            .iter()
            .map(|l| l.wrap_boundaries().len() + 1)
            .sum::<usize>()
            .max(1)
    }

    pub fn set_blink(&mut self, blink: bool) {
        self.blink = blink;
        if !blink {
            self.blink_task = None;
        }
    }

    fn touch(&mut self) {
        self.last_activity = std::time::Instant::now();
    }

    fn caret_visible_and_schedule(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.blink {
            return true;
        }
        let elapsed = self.last_activity.elapsed();
        if self.blink_task.is_none() {
            let wait = crate::caret_blink::until_next_flip(elapsed);
            self.blink_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |area, cx| {
                    area.blink_task = None;
                    cx.notify();
                });
            }));
        }
        crate::caret_blink::visible(elapsed)
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.touch();
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.goal_x = None;
        self.touch();
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.select_to(offset);
        self.goal_x = None;
        self.touch();
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.buffer.selected_range();
        if range.is_empty() {
            self.move_to(self.buffer.previous_boundary(self.buffer.cursor()), cx);
        } else {
            self.move_to(range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.buffer.selected_range();
        if range.is_empty() {
            self.move_to(self.buffer.next_boundary(range.end), cx);
        } else {
            self.move_to(range.end, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.previous_boundary(self.buffer.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.next_boundary(self.buffer.cursor()), cx);
    }

    /// Lên hay xuống một hàng đã dàn, giữ cột mong muốn.
    fn vertical(&mut self, rows: i32, select: bool, cx: &mut Context<Self>) {
        let cursor = self.buffer.cursor();
        let Some(pos) = self.position_for_offset(cursor) else {
            return;
        };
        let goal = self.goal_x.unwrap_or(pos.x);
        let target_y = pos.y + self.last_line_height * (rows as f32) + self.last_line_height / 2.0;
        let offset = self.offset_for_local_point(point(goal, target_y));
        if select {
            self.buffer.select_to(offset);
        } else {
            self.buffer.move_to(offset);
        }
        self.goal_x = Some(goal);
        self.touch();
        cx.notify();
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_all();
        cx.notify();
    }

    /// Home và End: đầu và cuối dòng cứng.
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let (start, _) = hard_line_range(self.buffer.content(), self.buffer.cursor());
        self.move_to(start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let (_, end) = hard_line_range(self.buffer.content(), self.buffer.cursor());
        self.move_to(end, cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        let (start, _) = hard_line_range(self.buffer.content(), self.buffer.cursor());
        self.select_to(start, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        let (_, end) = hard_line_range(self.buffer.content(), self.buffer.cursor());
        self.select_to(end, cx);
    }

    fn keep_in_box(&mut self, _: &KeepInBox, _: &mut Window, _: &mut Context<Self>) {}

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.content().len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.backspace() {
            self.changed(cx);
        } else {
            window.play_system_bell();
        }
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.delete() {
            self.changed(cx);
        } else {
            window.play_system_bell();
        }
    }

    /// Enter: xuống dòng cứng trong đoạn (D62).
    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.replace_text(None, "\n");
        self.changed(cx);
    }

    fn commit(&mut self, _: &Commit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Commit);
    }

    fn save_document(&mut self, _: &SaveDocument, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Save);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Cancel);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.buffer.replace_text(None, &normalize_newlines(&text));
            self.changed(cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.selected_range().is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.buffer.selected_text().to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.selected_range().is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.buffer.selected_text().to_string(),
            ));
            self.buffer.replace_text(None, "");
            self.changed(cx);
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        let offset = self.offset_for_window_point(event.position);
        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let offset = self.offset_for_window_point(event.position);
            self.select_to(offset, cx);
        }
    }

    /// Vị trí (góc trên trái của hàng, gốc là góc trên trái ô) của một byte, theo lần dàn trước.
    fn position_for_offset(&self, offset: usize) -> Option<Point<Pixels>> {
        let lh = self.last_line_height;
        let starts = hard_line_starts(self.buffer.content());
        let (line, local) = locate(&starts, offset);
        let mut y = px(0.0);
        for wrapped in self.last_lines.iter().take(line) {
            y += wrapped.size(lh).height;
        }
        let wrapped = self.last_lines.get(line)?;
        let p = wrapped.position_for_index(local, lh)?;
        Some(point(p.x, y + p.y))
    }

    fn offset_for_local_point(&self, p: Point<Pixels>) -> usize {
        let lh = self.last_line_height;
        let content = self.buffer.content();
        if p.y < px(0.0) {
            return 0;
        }
        let starts = hard_line_starts(content);
        let mut y = px(0.0);
        for (i, wrapped) in self.last_lines.iter().enumerate() {
            let h = wrapped.size(lh).height;
            if p.y < y + h || i + 1 == self.last_lines.len() {
                let local_y = (p.y - y).min(h - px(1.0)).max(px(0.0));
                let local = match wrapped.closest_index_for_position(point(p.x, local_y), lh) {
                    Ok(ix) | Err(ix) => ix,
                };
                let start = starts.get(i).copied().unwrap_or(content.len());
                return (start + local).min(content.len());
            }
            y += h;
        }
        content.len()
    }

    fn offset_for_window_point(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        self.offset_for_local_point(point(position.x - bounds.left(), position.y - bounds.top()))
    }

    fn utf16_relative_to_text(text: &str, utf16: usize) -> usize {
        let mut units = 0;
        for (byte, ch) in text.char_indices() {
            if units + ch.len_utf16() > utf16 {
                return byte;
            }
            units += ch.len_utf16();
        }
        text.len()
    }
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        actual_range.replace(self.buffer.range_to_utf16(&range));
        Some(self.buffer.content()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selected_range()),
            reversed: self.buffer.selection_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked_range()
            .map(|range| self.buffer.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.buffer.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.buffer.range_from_utf16(&r));
        self.buffer
            .replace_text(range, &normalize_newlines(new_text));
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.buffer.range_from_utf16(&r));
        let new_selected = new_selected_range_utf16.map(|sel| {
            Self::utf16_relative_to_text(new_text, sel.start)
                ..Self::utf16_relative_to_text(new_text, sel.end)
        });
        self.buffer.replace_and_mark(range, new_text, new_selected);
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        let start = self.position_for_offset(range.start)?;
        let end = self.position_for_offset(range.end).unwrap_or(start);
        let lh = self.last_line_height;
        Some(Bounds::from_corners(
            point(bounds.left() + start.x, bounds.top() + start.y),
            point(
                bounds.left() + end.x.max(start.x),
                bounds.top() + end.y.max(start.y) + lh,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let offset = self.offset_for_local_point(point(p.x - bounds.left(), p.y - bounds.top()));
        Some(self.buffer.offset_to_utf16(offset))
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

struct AreaElement {
    area: Entity<TextArea>,
}

struct AreaPrepaint {
    lines: Vec<WrappedLine>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl IntoElement for AreaElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn runs_for(
    len: usize,
    marked: Option<Range<usize>>,
    font: gpui::Font,
    color: gpui::Hsla,
) -> Vec<TextRun> {
    let run = TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    match marked {
        Some(m) => [
            TextRun {
                len: m.start,
                ..run.clone()
            },
            TextRun {
                len: m.end - m.start,
                underline: Some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.0),
                    wavy: false,
                }),
                ..run.clone()
            },
            TextRun {
                len: len - m.end,
                ..run
            },
        ]
        .into_iter()
        .filter(|r| r.len > 0)
        .collect(),
        None => vec![run],
    }
}

fn shape(
    window: &mut Window,
    text: &str,
    marked: Option<Range<usize>>,
    wrap_width: Option<Pixels>,
) -> Vec<WrappedLine> {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let runs = runs_for(text.len(), marked, style.font(), style.color);
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            font_size,
            &runs,
            wrap_width,
            None,
        )
        .map(|lines| lines.into_iter().collect())
        .unwrap_or_default()
}

impl Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = AreaPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let area = self.area.read(cx);
        let text = area.buffer.content().to_string();
        let wrap = area.wrap_width.map(px);
        let lines = shape(window, &text, None, wrap);
        let rows: usize = lines
            .iter()
            .map(|l| l.wrap_boundaries().len() + 1)
            .sum::<usize>()
            .max(1);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let lh = window.line_height();
        let (text, marked, selected, cursor) = {
            let area = self.area.read(cx);
            (
                area.buffer.content().to_string(),
                area.buffer.marked_range(),
                area.buffer.selected_range(),
                area.buffer.cursor(),
            )
        };
        let lines = shape(window, &text, marked.clone(), Some(bounds.size.width));
        // Ghi lần dàn này để tính vị trí (chuột, lên/xuống, IME). `WrappedLine` không Clone; dàn lại một
        // lần nữa lấy từ bộ nhớ đệm dàn chữ của khung hình.
        let stored = shape(window, &text, marked, Some(bounds.size.width));
        let accent = gpui::rgba(crate::button::pack(chef_theme::light::C_ACCENT));
        self.area.update(cx, |area, _| {
            area.last_lines = stored;
            area.last_bounds = Some(bounds);
            area.last_line_height = lh;
        });
        let area = self.area.read(cx);
        let mut selection = Vec::new();
        let mut cursor_quad = None;
        if selected.is_empty() {
            if let Some(p) = area.position_for_offset(cursor) {
                cursor_quad = Some(fill(
                    Bounds::new(
                        point(bounds.left() + p.x, bounds.top() + p.y),
                        size(px(2.), lh),
                    ),
                    accent,
                ));
            }
        } else if let (Some(a), Some(b)) = (
            area.position_for_offset(selected.start),
            area.position_for_offset(selected.end),
        ) {
            for [l, t, r, btm] in selection_rects(
                (f32::from(a.x), f32::from(a.y)),
                (f32::from(b.x), f32::from(b.y)),
                f32::from(bounds.size.width),
                f32::from(lh),
            ) {
                selection.push(fill(
                    Bounds::from_corners(
                        point(bounds.left() + px(l), bounds.top() + px(t)),
                        point(bounds.left() + px(r), bounds.top() + px(btm)),
                    ),
                    gpui::rgba(0xe11d_2e2e),
                ));
            }
        }
        AreaPrepaint {
            lines,
            cursor: cursor_quad,
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.area.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.area.clone()),
            cx,
        );
        for quad in prepaint.selection.drain(..) {
            window.paint_quad(quad);
        }
        let lh = window.line_height();
        let mut y = bounds.top();
        for line in &prepaint.lines {
            let _ = line.paint(
                point(bounds.left(), y),
                lh,
                gpui::TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
            y += line.size(lh).height;
        }
        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
            && self
                .area
                .update(cx, |area, cx| area.caret_visible_and_schedule(cx))
        {
            window.paint_quad(cursor);
        }
    }
}

impl Render for TextArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::keep_in_box))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::save_document))
            .on_action(cx.listener(Self::cancel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .text_size(px(self.font_px))
            .line_height(px((self.font_px * 1.3).max(8.0)))
            .child(AreaElement { area: cx.entity() })
    }
}
