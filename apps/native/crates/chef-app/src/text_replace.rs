//! Bôi đen rồi Sửa (TASKS_RUST R7.02; FEATURES D8; NOTES D62, D64, D65, D70).
//!
//! Trong chế độ Sửa chữ, chữ trên trang được chọn theo dòng của lõi (`text.getLines`, vị trí từng ký tự),
//! không theo lớp chữ pdfium của viewer, vì phiên sửa cần mã đoạn. Enter mở chữ đang chọn thành khung
//! sửa với đúng vùng đó được chọn trong ô nhập (D70): gõ thay vùng đó, không nối thêm. Ctrl+Enter hoặc bấm
//! ra ngoài khung ghi đoạn bằng `text.editParagraph` (một bản sửa, có hoàn tác); Esc bỏ, không ghi gì.
//!
//! File này chỉ có logic thuần; viewer gọi lõi và vẽ.

use serde_json::Value;

use crate::text_edit_model::{PageSelection, RangeBox, paragraph_glyphs, range_boxes};
use crate::text_edit_state::{CommitPlan, TextEditState};
use crate::text_paragraph_model::{
    FontStrategy, Keep, ParagraphStyle, TextLine, edit_paragraph_params, paragraph_lines,
};

/// Mã tài liệu của phiên trong một viewer (mỗi viewer một tài liệu).
pub const DOC_ID: &str = "doc";

/// Khóa bộ nhớ đệm dòng theo bản sửa: tài liệu mở lại (`generation`) hoặc bản sửa áp tại chỗ
/// (`revision`) đổi thì dòng cũ bị bỏ.
pub fn lines_key(generation: u64, revision: u64) -> String {
    format!("g{generation}r{revision}")
}

/// Trang cần đọc dòng tiếp theo: trang nhìn thấy đầu tiên chưa có, khi chế độ bật, không có phiên đang mở,
/// không đọc dở và viewer rảnh. Không bao giờ đọc khi chế độ tắt (lõi khởi động lười, R3.03).
pub fn next_page_to_read(
    state: &TextEditState,
    visible: &[usize],
    reading: bool,
    busy: bool,
) -> Option<usize> {
    if !state.active || state.session.is_some() || reading || busy {
        return None;
    }
    visible
        .iter()
        .copied()
        .find(|page| !state.lines.contains_key(page))
}

/// Khung của đoạn (pt): hộp bao các dòng của đoạn.
pub fn paragraph_bbox(lines: &[TextLine], paragraph_id: &str) -> Option<[f64; 4]> {
    paragraph_lines(lines, paragraph_id)
        .iter()
        .map(|l| l.bbox)
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
}

/// Tham số `text.editParagraph` cho một lần ghi: chỉ đổi chữ, giữ kiểu, font tự chọn (giữ font gốc khi đủ
/// ký tự, D63). `None` khi không cần gọi lõi.
pub fn commit_params(plan: &CommitPlan) -> Option<Value> {
    match plan {
        CommitPlan::Write {
            page_index,
            paragraph_id,
            text,
            ..
        } => Some(edit_paragraph_params(
            *page_index,
            paragraph_id,
            text,
            FontStrategy::Auto,
            None,
            &ParagraphStyle::default(),
            &Keep::Keep,
        )),
        CommitPlan::Skip | CommitPlan::JustClose => None,
    }
}

/// Lời nhắc khi một thao tác khác đến lúc khung sửa đang mở.
pub const CLOSE_BEFORE_EDIT_KEY: &str = "textEdit.mode.closeBeforeEdit";

/// Khung sửa đang mở và chưa ghi: mọi bản sửa khác bị từ chối, vì bản sửa mới đóng khung và chữ đang gõ
/// sẽ mất (D64). Lệnh ghi của chính khung đi qua vì `plan_commit` đã đặt `committing`.
pub fn session_blocks_edit(state: &TextEditState) -> bool {
    state.session.as_ref().is_some_and(|s| !s.committing)
}

/// Việc của một phím trong khung sửa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKey {
    /// Chữ đổi: cập nhật phiên.
    Changed,
    /// Ctrl+Enter: ghi đoạn.
    Commit,
    /// Esc: bỏ phiên, không ghi.
    Cancel,
    /// Enter và Shift+Enter: không ghi (D62: Enter là xuống dòng trong đoạn, làm ở R7.04).
    Ignore,
}

pub fn session_key(event: chef_ui::text_input::TextInputEvent) -> SessionKey {
    use chef_ui::text_input::TextInputEvent as E;
    match event {
        E::Changed => SessionKey::Changed,
        E::Commit => SessionKey::Commit,
        E::Cancel => SessionKey::Cancel,
        E::Submit | E::SubmitBack => SessionKey::Ignore,
    }
}

/// Hộp tô vùng chọn trên trang `page` (pt), mỗi hàng một hộp. Rỗng khi không chọn hay khoảng rỗng.
pub fn selection_boxes(state: &TextEditState, page: usize) -> Vec<RangeBox> {
    let Some(sel) = state.selection.as_ref().filter(|s| s.page_index == page) else {
        return Vec::new();
    };
    let Some(lines) = state.lines.get(&page) else {
        return Vec::new();
    };
    let pg = paragraph_glyphs(lines, &sel.paragraph_id);
    range_boxes(&pg, sel.anchor, sel.caret)
}

/// Chữ đang chọn (để kênh debug và E2E đọc).
pub fn selected_text(state: &TextEditState) -> Option<String> {
    let PageSelection {
        page_index,
        paragraph_id,
        anchor,
        caret,
    } = state.selection.as_ref()?;
    let lines = state.lines.get(page_index)?;
    let text = paragraph_glyphs(lines, paragraph_id).text;
    let (lo, hi) = ((*anchor).min(*caret), (*anchor).max(*caret));
    Some(text.chars().skip(lo).take(hi - lo).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_edit_state::plan_commit;
    use chef_ui::text_buffer::TextBuffer;
    use chef_ui::text_input::TextInputEvent;

    const LINE: &str = "Thanh toán trong vòng 30 ngày.";

    fn line(id: &str, pid: &str, text: &str, bbox: [f64; 4]) -> TextLine {
        let n = text.chars().count().max(1) as f64;
        let w = (bbox[2] - bbox[0]) / n;
        TextLine {
            id: id.into(),
            page_index: 0,
            paragraph_id: Some(pid.into()),
            editable: true,
            bbox,
            text: text.into(),
            font_size: 11.0,
            glyphs: Some(
                (0..text.chars().count())
                    .map(|i| (bbox[0] + i as f64 * w, bbox[0] + (i + 1) as f64 * w))
                    .collect(),
            ),
            ..TextLine::default()
        }
    }

    fn state() -> TextEditState {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.reset_for(&lines_key(3, 0));
        s.set_page(
            &lines_key(3, 0),
            0,
            vec![
                line(
                    "l0",
                    "P0:a:0",
                    "Bên A là Công ty ABC.",
                    [72.0, 70.0, 300.0, 84.0],
                ),
                // 30 ký tự, mỗi ký tự rộng 6 pt.
                line("l1", "P0:a:1", LINE, [72.0, 140.0, 252.0, 154.0]),
            ],
            None,
            None,
        );
        s
    }

    /// x giữa ký tự thứ `i` của dòng 30 ký tự.
    fn x_of(i: usize) -> f64 {
        72.0 + 6.0 * i as f64 + 3.0
    }

    #[test]
    fn double_click_word_then_edit_replaces_only_that_word() {
        // D70: the word is selected in the box too, typing replaces it, nothing is appended.
        let mut s = state();
        s.select_at(0, x_of(18), 147.0, false, true);
        assert_eq!(selected_text(&s).as_deref(), Some("vòng"));
        let open = s.session_for_selection(DOC_ID).expect("session");
        assert_eq!(open.original, LINE);
        assert_eq!((open.anchor, open.caret), (Some(17), Some(21)));

        let mut buffer = TextBuffer::new(&open.original);
        buffer.select_chars(open.anchor.unwrap(), open.caret.unwrap());
        assert_ne!(
            buffer.cursor(),
            buffer.content().len(),
            "the caret is not at the end while a range is selected"
        );
        buffer.replace_text(None, "X");
        s.open_session(open);
        let (anchor, caret) = buffer.selected_chars();
        s.change_session_text(buffer.content(), caret, anchor);

        let plan = plan_commit(&mut s);
        let params = commit_params(&plan).expect("write");
        assert_eq!(params["newText"], "Thanh toán trong X 30 ngày.");
        assert_eq!(params["paragraphId"], "P0:a:1");
        assert_eq!(params["pageIndex"], 0);
        assert_eq!(params["fontStrategy"], "auto");
        assert_eq!(params["keepStyle"], true);
    }

    #[test]
    fn drag_selects_a_range_and_escape_writes_nothing() {
        let mut s = state();
        s.select_at(0, x_of(6) - 3.0, 147.0, false, false);
        s.drag_selection(x_of(9) + 3.0, 147.0);
        assert_eq!(selected_text(&s).as_deref(), Some("toán"));
        let open = s.session_for_selection(DOC_ID).unwrap();
        s.open_session(open);
        // Esc: the session is dropped without a core call.
        crate::text_edit_state::discard_pending(&mut s);
        assert!(s.session.is_none());
        assert_eq!(commit_params(&plan_commit(&mut s)), None);
    }

    #[test]
    fn unchanged_text_just_closes() {
        let mut s = state();
        s.select_at(0, x_of(18), 147.0, false, true);
        let open = s.session_for_selection(DOC_ID).unwrap();
        s.open_session(open);
        let plan = plan_commit(&mut s);
        assert_eq!(plan, CommitPlan::JustClose);
        assert_eq!(commit_params(&plan), None);
        assert!(s.session.is_none());
    }

    #[test]
    fn selection_boxes_cover_the_selected_glyphs_on_that_page_only() {
        let mut s = state();
        s.select_at(0, x_of(18), 147.0, false, true);
        let boxes = selection_boxes(&s, 0);
        assert_eq!(boxes.len(), 1);
        assert!((boxes[0].left - (72.0 + 6.0 * 17.0)).abs() < 1e-9);
        assert!((boxes[0].width - 24.0).abs() < 1e-9);
        assert!(selection_boxes(&s, 1).is_empty());
    }

    #[test]
    fn pages_are_read_only_in_the_mode_and_once() {
        let mut s = state();
        assert_eq!(next_page_to_read(&s, &[0, 1], false, false), Some(1));
        assert_eq!(
            next_page_to_read(&s, &[0, 1], true, false),
            None,
            "one read at a time"
        );
        assert_eq!(
            next_page_to_read(&s, &[0, 1], false, true),
            None,
            "viewer busy"
        );
        assert_eq!(
            next_page_to_read(&s, &[0], false, false),
            None,
            "already read"
        );
        s.set_active(false);
        assert_eq!(
            next_page_to_read(&s, &[1], false, false),
            None,
            "never read with the mode off (lazy core)"
        );
        s.set_active(true);
        s.select_at(0, x_of(18), 147.0, false, true);
        let open = s.session_for_selection(DOC_ID).unwrap();
        s.open_session(open);
        assert_eq!(
            next_page_to_read(&s, &[1], false, false),
            None,
            "not while editing"
        );
    }

    #[test]
    fn paragraph_box_bounds_its_lines() {
        let s = state();
        let lines = s.lines.get(&0).unwrap();
        assert_eq!(
            paragraph_bbox(lines, "P0:a:1"),
            Some([72.0, 140.0, 252.0, 154.0])
        );
        assert_eq!(paragraph_bbox(lines, "missing"), None);
    }

    #[test]
    fn keys_in_the_box() {
        assert_eq!(session_key(TextInputEvent::Commit), SessionKey::Commit);
        assert_eq!(session_key(TextInputEvent::Cancel), SessionKey::Cancel);
        assert_eq!(session_key(TextInputEvent::Changed), SessionKey::Changed);
        assert_eq!(
            session_key(TextInputEvent::Submit),
            SessionKey::Ignore,
            "Enter does not write (D62)"
        );
    }

    #[test]
    fn an_open_box_blocks_other_edits_but_not_its_own_write() {
        let mut s = state();
        assert!(!session_blocks_edit(&s));
        s.select_at(0, x_of(18), 147.0, false, true);
        let open = s.session_for_selection(DOC_ID).unwrap();
        s.open_session(open);
        assert!(
            session_blocks_edit(&s),
            "Undo or a page op would drop the typed text"
        );
        s.change_session_text("Thanh toán trong X 30 ngày.", 18, 18);
        let plan = plan_commit(&mut s);
        assert!(matches!(plan, CommitPlan::Write { .. }));
        assert!(!session_blocks_edit(&s), "the box's own write goes through");
    }

    #[test]
    fn a_new_revision_has_a_new_key() {
        assert_ne!(lines_key(3, 0), lines_key(4, 0));
        assert_ne!(lines_key(3, 0), lines_key(3, 1));
    }
}
