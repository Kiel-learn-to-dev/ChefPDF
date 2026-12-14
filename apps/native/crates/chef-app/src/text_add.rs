//! Thêm văn bản (R7.07, D1, D66): khung chữ mới đặt tại điểm đã bấm trên trang khi công cụ "Thêm văn
//! bản" bật. Ctrl+Enter hay bấm ra ngoài ghi khung thành một chữ phủ (`overlay.addText`, một bản sửa,
//! font Be Vietnam Pro nhúng nên đủ dấu tiếng Việt). Chữ trống chỉ đóng khung. Esc bỏ khung, không ghi.
//! Lõi từ chối thì khung còn nguyên chữ (D64).

use serde_json::Value;

use crate::overlay_common::Unit;
use crate::overlay_model::{TextForm, add_text_params};
use crate::text_edit_state::{DraftPlan, NEW_TEXT_SIZE, TextEditState, plan_draft};

/// Bề rộng khung nháp trên trang, pt (như bản Electron: 220 pt theo tỉ lệ trang).
pub const DRAFT_WIDTH_PT: f32 = 220.0;

/// Việc khi ghi khung nháp.
#[derive(Debug, Clone, PartialEq)]
pub enum DraftWrite {
    /// Không có khung.
    Nothing,
    /// Chữ trống: chỉ đóng khung.
    JustClose,
    /// `overlay.addText` với tham số này.
    Write(Value),
}

/// Tham số ghi khung nháp đang mở trên tài liệu có `page_count` trang.
pub fn draft_write(state: &TextEditState, page_count: usize) -> DraftWrite {
    match plan_draft(state) {
        DraftPlan::None => DraftWrite::Nothing,
        DraftPlan::JustClose => DraftWrite::JustClose,
        DraftPlan::Write {
            page_index,
            x,
            y,
            text,
        } => {
            let form = TextForm {
                text,
                font_size: NEW_TEXT_SIZE,
                unit: Unit::Pt,
                x,
                y,
                ..TextForm::default()
            };
            DraftWrite::Write(add_text_params(
                &form,
                page_index,
                page_count.max(page_index + 1),
            ))
        }
    }
}

/// Chữ của khung nháp chưa ghi (không tính khoảng trắng).
pub fn has_text(state: &TextEditState) -> bool {
    state
        .draft
        .as_ref()
        .is_some_and(|d| !d.text.trim().is_empty())
}

/// Một bản sửa khác lúc khung nháp có chữ chưa ghi sẽ làm mất chữ đó (D64): chặn, trừ khi chính khung
/// đang được ghi.
pub fn blocks_edit(state: &TextEditState, committing: bool) -> bool {
    has_text(state) && !committing
}

/// Việc của một lần bấm lên trang khi công cụ Thêm văn bản bật.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DraftPress {
    /// Khung đang mở có chữ: ghi nó (bấm ra ngoài khung là ghi, D64); khung mới mở ở lần bấm sau.
    CommitOpen,
    /// Mở khung mới tại điểm (khung trống cũ, nếu có, bị thay).
    Open { page_index: usize, x: f64, y: f64 },
}

pub fn press(state: &TextEditState, page_index: usize, x: f64, y: f64) -> DraftPress {
    if has_text(state) {
        DraftPress::CommitOpen
    } else {
        DraftPress::Open { page_index, x, y }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_draft(text: &str) -> TextEditState {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.set_adding_text(true);
        s.open_draft("d", 1, 72.5, 300.25);
        s.patch_draft(text);
        s
    }

    #[test]
    fn a_vietnamese_draft_is_one_overlay_text_at_the_pressed_point() {
        let s = with_draft("Ghi chú mới: đã kiểm tra");
        let DraftWrite::Write(p) = draft_write(&s, 3) else {
            panic!("write expected");
        };
        assert_eq!(p["text"], "Ghi chú mới: đã kiểm tra");
        assert_eq!(p["x"], 72.5);
        assert_eq!(p["y"], 300.25);
        assert_eq!(p["unit"], "pt");
        assert_eq!(p["anchor"], "top-left");
        assert_eq!(p["fontSize"], NEW_TEXT_SIZE);
        assert_eq!(
            p["fontName"], "BeVietnamPro",
            "Unicode font, full Vietnamese"
        );
        assert_eq!(p["opacity"], 1.0);
        assert!(p.get("width").is_none(), "one line per typed line, no wrap");
        // Only the page that was pressed.
        let pages = p.to_string();
        assert!(
            pages.contains("\"pages\":[1]") || pages.contains("\"pages\":\"2\""),
            "{pages}"
        );
    }

    #[test]
    fn empty_text_only_closes_and_no_draft_does_nothing() {
        assert_eq!(draft_write(&with_draft("  \n "), 1), DraftWrite::JustClose);
        assert_eq!(
            draft_write(&TextEditState::default(), 1),
            DraftWrite::Nothing
        );
    }

    #[test]
    fn typed_text_blocks_other_edits_until_it_is_being_written() {
        let s = with_draft("chữ");
        assert!(blocks_edit(&s, false));
        assert!(!blocks_edit(&s, true));
        assert!(!blocks_edit(&with_draft(" "), false));
        assert!(!blocks_edit(&TextEditState::default(), false));
    }

    #[test]
    fn a_press_writes_a_typed_box_or_opens_a_new_one() {
        assert_eq!(
            press(&with_draft("chữ"), 0, 1.0, 2.0),
            DraftPress::CommitOpen
        );
        assert_eq!(
            press(&with_draft(""), 0, 1.0, 2.0),
            DraftPress::Open {
                page_index: 0,
                x: 1.0,
                y: 2.0
            }
        );
    }
}
