//! Font gốc hoặc font thay thế, cảnh báo ký tự (R7.06, D8, D9).
//!
//! Lõi chọn font (`fontStrategy: auto`): giữ font gốc khi nó viết được mọi ký tự, thiếu thì thay bằng
//! font gần giống và nói vì sao trong `warnings` (chuỗi tiếng Việt của `substitution_note`, đã có tên
//! font và mã `U+XXXX` của ký tự vô hình). Module này nối câu trả lời của lõi với giao diện:
//! - khung đang mở xin `text.previewParagraph` với đúng tham số sẽ ghi, rồi hiện ghi chú trong hàng định
//!   dạng (`preview_notes` của `text_edit_state`, chuỗi giao diện qua `note_text`);
//! - sau khi ghi, `applied_note` cho dòng báo một lần (lõi không báo cảnh báo qua kênh nào khác).

use serde_json::Value;

use crate::text_edit_state::{NoteTone, ParaSession, SessionNote};
use crate::text_paragraph_model::{FontStrategy, Keep, ParagraphStyle, edit_paragraph_params};

/// Tham số của một lần ghi đoạn từ khung sửa, cũng là tham số xem trước: xem trước phải dùng cùng
/// chiến lược font với lần ghi, nếu không nó có thể báo "giữ font" khi lần ghi lại thay font.
pub fn paragraph_params(page_index: usize, paragraph_id: &str, text: &str) -> Value {
    edit_paragraph_params(
        page_index,
        paragraph_id,
        text,
        FontStrategy::Auto,
        None,
        &ParagraphStyle::default(),
        &Keep::Keep,
    )
}

/// Tham số `text.previewParagraph` cho chữ đang gõ trong khung.
pub fn preview_params(session: &ParaSession) -> Value {
    paragraph_params(session.page_index, &session.paragraph_id, &session.text)
}

/// Tên biến của mỗi chuỗi giao diện mà ghi chú dùng (khớp `{{…}}` trong `vi.json` và `en.json`).
fn note_var(key: &str) -> &'static str {
    match key {
        "textEdit.chip.missing" => "chars",
        "textEdit.warn.overflow" => "pt",
        "textEdit.warn.overlap" => "count",
        _ => "value",
    }
}

/// Chuỗi giao diện của một ghi chú theo ngôn ngữ hiện tại (đưa vào `preview_notes`).
pub fn note_text(key: &str, arg: &str) -> String {
    chef_ui::i18n::t_with(key, &[(note_var(key), arg)])
}

/// Ghi chú của một câu trả lời xem trước, mỗi điều một lần.
pub fn notes_for(data: &Value) -> Vec<SessionNote> {
    crate::text_edit_state::preview_notes(data, &note_text)
}

/// Dòng báo sau khi ghi một đoạn (`text.editParagraph`, `text.styleParagraph`): cảnh báo của lõi (thay
/// font, ký tự thiếu), chữ tràn và khối bị đè. `None` khi câu trả lời không phải của một đoạn hay không
/// có gì để báo. Ký tự thiếu mà không font nào viết được thì lõi đã từ chối ghi, nên không có ở đây.
pub fn applied_note(data: &Value) -> Option<String> {
    data.get("paragraphId")?;
    let parts: Vec<String> = notes_for(data)
        .into_iter()
        .filter(|n| n.tone == NoteTone::Warn)
        .map(|n| n.text)
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Lời báo của một lỗi sửa chữ của lõi (`message` là mã như `TEXT_GLYPH_MISSING`, chi tiết ở
/// `data.detail`), theo `textEdit.err.*` như bản Electron. Thiếu glyph thì kèm các ký tự thiếu, ký tự vô
/// hình bằng mã `U+XXXX`. `None` khi lỗi không phải lỗi sửa chữ đã biết.
pub fn text_error_text(error: &Value) -> Option<String> {
    let code = error.get("message")?.as_str()?.trim();
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        return None;
    }
    let key = format!("textEdit.err.{code}");
    chef_ui::i18n::catalog(chef_ui::i18n::language()).get(&key)?;
    let mut text = chef_ui::i18n::t(&key);
    let missing: Vec<char> = error
        .pointer("/data/detail/missing")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.chars().next())
                .collect()
        })
        .unwrap_or_default();
    if !missing.is_empty() {
        text.push(' ');
        text.push_str(&note_text(
            "textEdit.chip.missing",
            &crate::text_paragraph_model::chars_label(&missing),
        ));
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chef_ui::i18n::{Lang, translate_in};
    use serde_json::json;

    /// Chuỗi của `vi.json` với biến đã thay, đọc thẳng từ tệp (không qua bộ dịch).
    fn vi(path: &[&str], var: &str, value: &str) -> String {
        let all: Value =
            serde_json::from_str(include_str!("../../../assets/i18n/vi.json")).expect("vi.json");
        let mut node = &all;
        for p in path {
            node = &node[*p];
        }
        node.as_str()
            .expect("chuỗi có trong vi.json")
            .replace(&format!("{{{{{var}}}}}"), value)
    }

    #[test]
    fn note_strings_match_vi_json() {
        for (key, path, value) in [
            (
                "textEdit.chip.missing",
                ["textEdit", "chip", "missing"],
                "ư U+200B",
            ),
            (
                "textEdit.warn.overflow",
                ["textEdit", "warn", "overflow"],
                "12.5",
            ),
            (
                "textEdit.warn.overlap",
                ["textEdit", "warn", "overlap"],
                "2",
            ),
        ] {
            let var = note_var(key);
            let got = translate_in(Lang::Vi, key, None, &[(var, value)]);
            assert_eq!(got, vi(&path, var, value), "{key}");
            assert!(!got.contains("{{"), "{key}: biến chưa thay");
            let en = translate_in(Lang::En, key, None, &[(var, value)]);
            assert!(en.contains(value) && !en.contains("{{"), "{key} (en): {en}");
        }
    }

    #[test]
    fn core_warnings_pass_through_unchanged_and_once() {
        let warning = "Đã thay font Arial bằng Be Vietnam Pro vì font gốc thiếu: ư ớ.";
        let data = json!({
            "paragraphId": "P0:x:2",
            "fontTo": "Be Vietnam Pro",
            "missing": ["ư", "ớ"],
            "warnings": [warning],
            "overflow": 0.0,
            "overlapsBlockIds": [],
        });
        let notes = notes_for(&data);
        assert_eq!(notes.len(), 1, "một thay font là một ghi chú: {notes:?}");
        assert_eq!(notes[0].text, warning);
        assert_eq!(notes[0].tone, NoteTone::Warn);
        assert_eq!(applied_note(&data).as_deref(), Some(warning));
    }

    #[test]
    fn the_original_font_says_nothing() {
        let data = json!({
            "paragraphId": "P0:x:2",
            "fontTo": null,
            "missing": [],
            "warnings": [],
            "overflow": 0.0,
            "overlapsBlockIds": [],
        });
        assert!(notes_for(&data).is_empty());
        assert_eq!(applied_note(&data), None);
    }

    #[test]
    fn applied_note_is_only_for_paragraph_replies() {
        assert_eq!(applied_note(&json!({ "warnings": ["x"] })), None);
        let data = json!({ "paragraphId": "P0:x:1", "warnings": ["Đã dùng font Be Vietnam Pro."], "overflow": 3.0 });
        let note = applied_note(&data).expect("note");
        assert!(note.starts_with("Đã dùng font Be Vietnam Pro."));
        assert!(note.contains("3"), "{note}");
    }

    #[test]
    fn glyph_missing_error_names_the_characters_and_shows_invisible_ones_as_code_points() {
        chef_ui::i18n::set_language(Lang::Vi);
        let error = json!({
            "code": -32602,
            "message": "TEXT_GLYPH_MISSING",
            "data": { "kind": "INVALID_PARAMS", "detail": { "missing": ["\u{200b}", "ǆ"] } },
        });
        let text = text_error_text(&error).expect("text error");
        assert!(
            text.starts_with(&vi(&["textEdit", "err", "TEXT_GLYPH_MISSING"], "", "")),
            "{text}"
        );
        assert!(text.contains("U+200B") && text.contains('ǆ'), "{text}");
        assert!(!text.contains('\u{200b}'), "ký tự vô hình không hiện thô");
        let plain =
            json!({ "message": "PARAGRAPH_NOT_FOUND", "data": { "kind": "INVALID_PARAMS" } });
        assert_eq!(
            text_error_text(&plain).as_deref(),
            Some(vi(&["textEdit", "err", "PARAGRAPH_NOT_FOUND"], "", "").as_str())
        );
        assert_eq!(
            text_error_text(&json!({ "message": "Operation x needs a sessionId" })),
            None
        );
        assert_eq!(
            text_error_text(&json!({ "message": "NOT_A_TEXT_CODE" })),
            None
        );
    }

    #[test]
    fn preview_uses_the_commit_params() {
        let session = ParaSession {
            doc_id: "d".into(),
            page_index: 0,
            paragraph_id: "P0:x:2".into(),
            original: "a".into(),
            text: "Thanh toán trước".into(),
            caret: 0,
            anchor: 0,
            font_size: 11.0,
            rows: None,
            render: None,
            notes: Vec::new(),
            seq: 3,
            committing: false,
        };
        assert_eq!(
            preview_params(&session),
            paragraph_params(0, "P0:x:2", "Thanh toán trước")
        );
        assert_eq!(preview_params(&session)["fontStrategy"], "auto");
        assert_eq!(preview_params(&session)["newText"], "Thanh toán trước");
    }
}
