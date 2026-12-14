//! Lưu khi khung sửa chữ đang mở hay đang ghi (R7.12, D116): ghi khung trước, rồi mới lưu. Trước đây Lưu lúc
//! khung mở bị từ chối (D64), còn Lưu lúc khung đang ghi bị bỏ không một lời (lệnh khác đang chạy), nên
//! "bấm ra ngoài rồi Ctrl+S ngay" có thể không lưu gì. Nay Lưu được xếp hàng và chạy khi khung đã đóng.

use crate::text_edit_state::TextEditState;

/// Lưu hay Lưu thành.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveKind {
    Save,
    SaveAs,
}

/// Việc phải làm khi người dùng xin lưu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavePlan {
    /// Không có khung nào, không lệnh nào đang chạy: lưu ngay.
    SaveNow,
    /// Đoạn đang mở: ghi đoạn (hay đóng nếu chưa đổi), lưu sau.
    CommitParagraph,
    /// Khung chữ mới đang mở: ghi khung (hay đóng nếu trống), lưu sau.
    CommitDraft,
    /// Khung đang ghi hay một lệnh khác đang chạy: lưu khi xong.
    Wait,
}

pub fn save_plan(state: &TextEditState, draft_committing: bool, op_pending: bool) -> SavePlan {
    if let Some(s) = state.session.as_ref() {
        return if s.committing || op_pending {
            SavePlan::Wait
        } else {
            SavePlan::CommitParagraph
        };
    }
    if state.draft.is_some() {
        return if draft_committing || op_pending {
            SavePlan::Wait
        } else {
            SavePlan::CommitDraft
        };
    }
    if op_pending {
        SavePlan::Wait
    } else {
        SavePlan::SaveNow
    }
}

/// Lưu đang chờ chạy được chưa: không lệnh nào chạy, không khung nào mở. Khung còn mở mà không ghi (lõi từ
/// chối) thì lưu đã bị bỏ ở nhánh lỗi, không tới đây.
pub fn queued_save_ready(state: &TextEditState, op_pending: bool) -> bool {
    !op_pending && state.session.is_none() && state.draft.is_none()
}

/// Bước tiếp của một lần lưu đang chờ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuedStep {
    /// Khung đã đóng, không lệnh nào chạy: lưu.
    Run,
    /// Còn lệnh đang chạy hay khung đang ghi: chờ.
    Wait,
    /// Khung còn mở và rảnh (ví dụ lưu được xin lúc lõi đang đọc dòng của trang, chưa ghi khung): ghi khung
    /// một lần rồi lưu.
    CommitBox,
    /// Đã thử ghi khung mà khung vẫn mở, không gì chạy (lõi hay bảng khác từ chối): bỏ lưu.
    Drop,
}

pub fn queued_step(
    state: &TextEditState,
    draft_committing: bool,
    op_pending: bool,
    box_commit_tried: bool,
) -> QueuedStep {
    if queued_save_ready(state, op_pending) {
        return QueuedStep::Run;
    }
    let committing = draft_committing || state.session.as_ref().is_some_and(|s| s.committing);
    if op_pending || committing {
        return QueuedStep::Wait;
    }
    if box_commit_tried {
        QueuedStep::Drop
    } else {
        QueuedStep::CommitBox
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_edit_state::{OpenSession, plan_commit};

    fn with_session(text: &str) -> TextEditState {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.open_session(OpenSession {
            doc_id: "d".into(),
            page_index: 0,
            paragraph_id: "p1".into(),
            original: "Thanh toán".into(),
            font_size: 11.0,
            anchor: None,
            caret: None,
        });
        let end = text.chars().count();
        s.change_session_text(text, end, end);
        s
    }

    #[test]
    fn nothing_open_saves_now_unless_busy() {
        let s = TextEditState::default();
        assert_eq!(save_plan(&s, false, false), SavePlan::SaveNow);
        assert_eq!(save_plan(&s, false, true), SavePlan::Wait);
        assert!(queued_save_ready(&s, false));
        assert!(!queued_save_ready(&s, true));
    }

    #[test]
    fn an_open_paragraph_is_written_first_and_the_save_waits_for_it() {
        let mut s = with_session("Thanh toán ngay");
        assert_eq!(save_plan(&s, false, false), SavePlan::CommitParagraph);
        assert!(!queued_save_ready(&s, false), "the box is still open");
        let _ = plan_commit(&mut s);
        // Ghi đang chạy: một Ctrl+S nữa chỉ chờ, không bị bỏ.
        assert_eq!(save_plan(&s, false, true), SavePlan::Wait);
        assert!(!queued_save_ready(&s, true));
        s.close_session();
        assert!(queued_save_ready(&s, false));
    }

    #[test]
    fn an_unchanged_paragraph_just_closes_then_saves() {
        let mut s = with_session("Thanh toán");
        assert_eq!(save_plan(&s, false, false), SavePlan::CommitParagraph);
        let _ = plan_commit(&mut s);
        assert!(queued_save_ready(&s, false));
    }

    #[test]
    fn a_new_text_box_is_written_first() {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.set_adding_text(true);
        s.open_draft("d", 0, 72.0, 100.0);
        s.patch_draft("Ghi chú");
        assert_eq!(save_plan(&s, false, false), SavePlan::CommitDraft);
        assert_eq!(save_plan(&s, true, true), SavePlan::Wait);
        assert!(!queued_save_ready(&s, false));
        s.close_draft();
        assert!(queued_save_ready(&s, false));
    }

    #[test]
    fn a_save_asked_while_lines_are_read_writes_the_idle_box_once() {
        let mut s = with_session("Thanh toán ngay");
        // Lõi đang đọc dòng (D64 cho qua) lúc khung mở: lưu chờ.
        assert_eq!(save_plan(&s, false, true), SavePlan::Wait);
        assert_eq!(queued_step(&s, false, true, false), QueuedStep::Wait);
        // Đọc xong, khung còn mở và rảnh: ghi khung, không bỏ lưu.
        assert_eq!(queued_step(&s, false, false, false), QueuedStep::CommitBox);
        let _ = plan_commit(&mut s);
        assert_eq!(queued_step(&s, false, true, true), QueuedStep::Wait);
        s.close_session();
        assert_eq!(queued_step(&s, false, false, true), QueuedStep::Run);
    }

    #[test]
    fn a_box_that_stays_open_after_one_try_drops_the_save() {
        let s = with_session("Thanh toán ngay");
        assert_eq!(queued_step(&s, false, false, true), QueuedStep::Drop);
    }
}
