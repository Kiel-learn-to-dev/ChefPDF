//! Chế độ Sửa chữ (TASKS_RUST R7.01; FEATURES B11; NOTES D66, D112).
//!
//! Một nút bật hoặc tắt chế độ, như bản Electron (`edit.textEdit`). Chế độ tắt là "Xem và Chọn": cuộn, chọn
//! và copy chữ (R2.25b) như cũ, còn thao tác sửa chữ trên trang bị khóa và có thông báo. Chế độ bật: chọn
//! rồi sửa chữ (R7.02), Thêm văn bản (R7.07). Thanh dưới hiện "Chế độ Chỉnh sửa" khi bật.
//!
//! File này chỉ có logic thuần; viewer gọi và tự dọn các công cụ khác (vẽ, đối tượng, chèn ảnh, vẽ form).

use crate::text_edit_state::TextEditState;

/// Khóa i18n của thông báo khi thử sửa chữ lúc chế độ đang tắt.
pub const LOCKED_KEY: &str = "textEdit.mode.locked";
/// Khóa i18n của nhãn chế độ ở thanh dưới.
pub const STATUS_KEY: &str = "status.mode.edit";
/// Id của nút trên thanh công cụ (E2E tìm theo id).
pub const BUTTON_ID: &str = "text-edit-mode";
/// Id của nhãn chế độ ở thanh dưới.
pub const STATUS_ID: &str = "status-mode";

/// Khóa i18n khi tài liệu đã ký: sửa chữ làm hỏng chữ ký (như bản Electron, `overlay.signedBlocked`).
pub const SIGNED_KEY: &str = "overlay.signedBlocked";

/// Điều kiện của viewer khi bật chế độ.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Busy {
    /// Một thao tác đang chạy.
    pub operation_pending: bool,
    /// Đang chuyển sang bản sửa mới.
    pub switching: bool,
    /// Lõi mất kết nối hoặc cần nạp lại trạng thái: không sửa được tới khi nạp lại.
    pub edit_blocked: bool,
    /// Tài liệu có chữ ký số.
    pub signed: bool,
}

impl Busy {
    fn busy(self) -> bool {
        self.operation_pending || self.switching || self.edit_blocked
    }
}

/// Kết quả của một lần bấm nút hoặc lệnh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    /// Chế độ vừa bật: viewer tắt các công cụ khác.
    On,
    /// Chế độ vừa tắt: phiên và nháp đang mở được giữ để lớp giao diện ghi (D64).
    Off,
    /// Chế độ đã bật từ trước, vẫn bật.
    Unchanged,
    /// Bận: không đổi gì.
    Refused,
    /// Tài liệu đã ký: không bật, viewer báo `SIGNED_KEY`.
    Signed,
}

/// Điều kiện để bật chế độ.
fn may_turn_on(busy: Busy) -> Option<Toggle> {
    if busy.busy() {
        Some(Toggle::Refused)
    } else if busy.signed {
        Some(Toggle::Signed)
    } else {
        None
    }
}

/// Bật hoặc tắt chế độ. Tắt luôn được (phiên và nháp vẫn giữ), để chế độ không bị kẹt khi viewer bận.
pub fn toggle(state: &mut TextEditState, busy: Busy) -> Toggle {
    if state.active {
        state.set_active(false);
        return Toggle::Off;
    }
    if let Some(refused) = may_turn_on(busy) {
        return refused;
    }
    state.set_active(true);
    Toggle::On
}

/// Lệnh "Thêm văn bản" (`edit.addText`): bật chế độ nếu chưa bật, rồi bật công cụ Thêm văn bản (D66).
pub fn enter_add_text(state: &mut TextEditState, busy: Busy) -> Toggle {
    if let Some(refused) = may_turn_on(busy) {
        return refused;
    }
    let was_on = state.active;
    state.set_active(true);
    state.set_adding_text(true);
    if was_on {
        Toggle::Unchanged
    } else {
        Toggle::On
    }
}

/// Tắt chế độ khi một công cụ khác (vẽ, chọn đối tượng, chèn ảnh, vẽ form) được bật.
/// Trả `true` nếu chế độ đã bật trước đó.
pub fn leave(state: &mut TextEditState) -> bool {
    let was = state.active;
    if was {
        state.set_active(false);
    }
    was
}

/// Gọi mỗi lần vẽ: tài liệu bị khóa sửa (lõi cần nạp lại) hoặc đã ký thì chế độ tự tắt, không kẹt ở trạng thái bật
/// mà nút đã bị vô hiệu. Trả `true` nếu vừa tắt.
pub fn enforce(state: &mut TextEditState, busy: Busy) -> bool {
    (busy.edit_blocked || busy.signed) && leave(state)
}

/// Yêu cầu sửa chữ (nút Sửa, phím Enter khi có chữ đang chọn). Chế độ tắt thì bị khóa và trả khóa thông báo.
pub fn require_active(state: &TextEditState) -> Result<(), &'static str> {
    if state.active {
        Ok(())
    } else {
        Err(LOCKED_KEY)
    }
}

/// Khóa nhãn của thanh dưới, `None` khi chế độ tắt (giống bản Electron).
pub fn status_key(active: bool) -> Option<&'static str> {
    active.then_some(STATUS_KEY)
}

/// Khóa nhãn truy cập của nút: đổi theo trạng thái để E2E và trình đọc biết bật hay tắt.
pub fn button_label_key(active: bool) -> &'static str {
    if active {
        "textEdit.mode.on"
    } else {
        "textEdit.mode.off"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_edit_model::PageSelection;
    use crate::text_edit_state::Draft;

    fn busy_none() -> Busy {
        Busy::default()
    }

    #[test]
    fn toggle_flips_the_mode() {
        let mut s = TextEditState::default();
        assert_eq!(toggle(&mut s, busy_none()), Toggle::On);
        assert!(s.active);
        assert_eq!(toggle(&mut s, busy_none()), Toggle::Off);
        assert!(!s.active);
    }

    #[test]
    fn turning_on_is_refused_while_busy_but_turning_off_always_works() {
        for busy in [
            Busy {
                operation_pending: true,
                ..Busy::default()
            },
            Busy {
                switching: true,
                ..Busy::default()
            },
            Busy {
                edit_blocked: true,
                ..Busy::default()
            },
        ] {
            let mut s = TextEditState::default();
            assert_eq!(toggle(&mut s, busy), Toggle::Refused);
            assert!(!s.active);
            let mut on = TextEditState::default();
            on.set_active(true);
            assert_eq!(toggle(&mut on, busy), Toggle::Off, "never stuck on");
            assert!(!on.active);
        }
    }

    #[test]
    fn signed_documents_refuse_the_mode_with_a_message() {
        let signed = Busy {
            signed: true,
            ..Busy::default()
        };
        let mut s = TextEditState::default();
        assert_eq!(toggle(&mut s, signed), Toggle::Signed);
        assert_eq!(enter_add_text(&mut s, signed), Toggle::Signed);
        assert!(!s.active && !s.adding_text);
        assert_eq!(SIGNED_KEY, "overlay.signedBlocked");
    }

    #[test]
    fn enforce_turns_the_mode_off_when_editing_becomes_impossible() {
        let mut s = TextEditState::default();
        s.set_active(true);
        assert!(!enforce(&mut s, Busy::default()));
        assert!(!enforce(
            &mut s,
            Busy {
                operation_pending: true,
                ..Busy::default()
            }
        ));
        assert!(s.active, "a running operation keeps the mode");
        assert!(enforce(
            &mut s,
            Busy {
                edit_blocked: true,
                ..Busy::default()
            }
        ));
        assert!(!s.active);
        s.set_active(true);
        assert!(enforce(
            &mut s,
            Busy {
                signed: true,
                ..Busy::default()
            }
        ));
        assert!(!s.active);
    }

    #[test]
    fn turning_off_keeps_draft_and_drops_selection_and_tool() {
        let mut s = TextEditState::default();
        toggle(&mut s, busy_none());
        s.set_adding_text(true);
        s.open_draft("d", 0, 10.0, 20.0);
        s.patch_draft("chữ đang gõ");
        s.set_selection(Some(PageSelection {
            page_index: 0,
            paragraph_id: "p0".into(),
            anchor: 0,
            caret: 3,
        }));
        assert_eq!(toggle(&mut s, busy_none()), Toggle::Off);
        assert!(s.selection.is_none());
        assert!(!s.adding_text);
        assert_eq!(
            s.draft,
            Some(Draft {
                doc_id: "d".into(),
                page_index: 0,
                x: 10.0,
                y: 20.0,
                text: "chữ đang gõ".into(),
            }),
            "typed text is never lost by leaving the mode (D64)"
        );
    }

    #[test]
    fn add_text_turns_the_mode_on_with_the_tool() {
        let mut s = TextEditState::default();
        assert_eq!(enter_add_text(&mut s, busy_none()), Toggle::On);
        assert!(s.active && s.adding_text);
        // Already on: stays on, the tool is switched on.
        let mut on = TextEditState::default();
        on.set_active(true);
        assert_eq!(enter_add_text(&mut on, busy_none()), Toggle::Unchanged);
        assert!(on.active && on.adding_text);
        let mut blocked = TextEditState::default();
        let busy = Busy {
            edit_blocked: true,
            ..Busy::default()
        };
        assert_eq!(enter_add_text(&mut blocked, busy), Toggle::Refused);
        assert!(!blocked.active && !blocked.adding_text);
    }

    #[test]
    fn leave_reports_whether_the_mode_was_on() {
        let mut s = TextEditState::default();
        assert!(!leave(&mut s));
        s.set_active(true);
        assert!(leave(&mut s));
        assert!(!s.active);
    }

    #[test]
    fn editing_is_locked_in_view_mode() {
        let mut s = TextEditState::default();
        assert_eq!(require_active(&s), Err(LOCKED_KEY));
        s.set_active(true);
        assert_eq!(require_active(&s), Ok(()));
    }

    #[test]
    fn status_and_button_labels_follow_the_mode() {
        assert_eq!(status_key(false), None);
        assert_eq!(status_key(true), Some("status.mode.edit"));
        assert_eq!(button_label_key(true), "textEdit.mode.on");
        assert_eq!(button_label_key(false), "textEdit.mode.off");
    }

    #[test]
    fn mode_strings_exist_in_both_languages() {
        for lang in ["vi", "en"] {
            let path = format!(
                "{}/../../assets/i18n/{lang}.json",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(&path).expect("i18n file");
            let json: serde_json::Value = serde_json::from_str(&text).expect("i18n JSON");
            for key in [
                LOCKED_KEY,
                SIGNED_KEY,
                STATUS_KEY,
                button_label_key(true),
                button_label_key(false),
                "textEdit.cmd",
                "overlay.cmd.addText",
                crate::text_replace::CLOSE_BEFORE_EDIT_KEY,
                "textEdit.fmt.machine",
                "textEdit.fmt.font",
                "textEdit.fmt.addText",
                "textEdit.fmt.edit",
                "textEdit.fmt.smaller",
                "textEdit.fmt.bigger",
                "textEdit.fmt.indent",
                "textEdit.fmt.lineSpacing",
                "textEdit.fmt.alignNone",
                "textEdit.fmt.pick",
                "textEdit.fmt.addingHint",
                "textEdit.para.size",
                "textEdit.para.bold",
                "textEdit.para.italic",
                "textEdit.para.align",
                "textEdit.para.alignLeft",
                "textEdit.para.alignCenter",
                "textEdit.para.alignRight",
                "textEdit.para.alignJustify",
                "textEdit.para.colour",
                "textEdit.session.hint",
                "textEdit.session.saving",
            ] {
                let value = key
                    .split('.')
                    .try_fold(&json, |node, part| node.get(part))
                    .and_then(|v| v.as_str());
                assert!(
                    value.is_some_and(|v| !v.is_empty()),
                    "{lang}.json missing {key}"
                );
            }
        }
    }
}
