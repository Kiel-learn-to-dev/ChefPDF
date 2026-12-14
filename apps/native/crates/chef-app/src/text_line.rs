//! Sửa mức dòng trên trang (TASKS_RUST R7.03; FEATURES D8; NOTES D66, D69).
//!
//! Trong chế độ Sửa chữ, mỗi đoạn sửa được có một viền đứt quanh vùng chữ của cả đoạn, không quanh từng
//! dòng hay từng từ (D69); đoạn đang mở không có viền đứt mà có khung liền của ô sửa. Bấm lên dòng chữ là
//! chọn chữ; bấm lên chỗ không có chữ là việc của lớp đối tượng (hình, ảnh), lớp này bỏ qua đối tượng chữ
//! (D66, D69).
//!
//! File này chỉ có logic thuần; viewer vẽ và gọi lõi.

use crate::text_edit_model::hit_line;
use crate::text_edit_state::TextEditState;
use crate::text_paragraph_model::TextLine;
use crate::text_replace::paragraph_bbox;

/// Viền của một đoạn: mã đoạn và hộp (pt).
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub paragraph_id: String,
    pub bbox: [f64; 4],
}

/// Viền đứt của các đoạn sửa được trên một trang, theo thứ tự xuất hiện, trừ đoạn đang mở.
pub fn paragraph_outlines(lines: &[TextLine], open_paragraph: Option<&str>) -> Vec<Outline> {
    let mut seen: Vec<&str> = Vec::new();
    for line in lines.iter().filter(|l| l.editable && !l.artifact) {
        if let Some(pid) = line.paragraph_id.as_deref()
            && Some(pid) != open_paragraph
            && !seen.contains(&pid)
        {
            seen.push(pid);
        }
    }
    seen.into_iter()
        .filter_map(|pid| {
            paragraph_bbox(lines, pid).map(|bbox| Outline {
                paragraph_id: pid.to_string(),
                bbox,
            })
        })
        .collect()
}

/// Một lần bấm trên trang trong chế độ Sửa chữ đi đâu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressTarget {
    /// Trúng dòng chữ sửa được: chọn chữ.
    Text,
    /// Không trúng chữ: lớp đối tượng (bỏ qua đối tượng chữ).
    Objects,
}

pub fn press_target(state: &TextEditState, page: usize, x: f64, y: f64) -> PressTarget {
    let hit = state
        .lines
        .get(&page)
        .and_then(|lines| hit_line(lines, x, y))
        .is_some_and(|l| l.paragraph_id.is_some());
    if hit {
        PressTarget::Text
    } else {
        PressTarget::Objects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, pid: Option<&str>, bbox: [f64; 4]) -> TextLine {
        TextLine {
            id: id.into(),
            paragraph_id: pid.map(Into::into),
            editable: true,
            bbox,
            text: "chữ".into(),
            font_size: 11.0,
            ..TextLine::default()
        }
    }

    fn lines() -> Vec<TextLine> {
        vec![
            line("l0", Some("P:0"), [72.0, 50.0, 200.0, 64.0]),
            line("l1", Some("P:1"), [72.0, 100.0, 300.0, 114.0]),
            line("l2", Some("P:1"), [72.0, 116.0, 250.0, 130.0]),
        ]
    }

    #[test]
    fn one_outline_per_paragraph_not_per_line_or_word() {
        let out = paragraph_outlines(&lines(), None);
        assert_eq!(
            out.len(),
            2,
            "three lines in two paragraphs give two outlines"
        );
        assert_eq!(out[0].paragraph_id, "P:0");
        assert_eq!(
            out[1].bbox,
            [72.0, 100.0, 300.0, 130.0],
            "the box spans both lines"
        );
    }

    #[test]
    fn the_open_paragraph_has_no_dashed_outline() {
        let out = paragraph_outlines(&lines(), Some("P:1"));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].paragraph_id, "P:0");
    }

    #[test]
    fn artifacts_and_uneditable_lines_get_no_outline() {
        let mut ls = lines();
        ls[0].artifact = true;
        ls.push(TextLine {
            editable: false,
            ..line("l3", Some("P:2"), [72.0, 200.0, 100.0, 214.0])
        });
        ls.push(line("l4", None, [72.0, 300.0, 100.0, 314.0]));
        let out = paragraph_outlines(&ls, None);
        assert_eq!(
            out.iter()
                .map(|o| o.paragraph_id.as_str())
                .collect::<Vec<_>>(),
            ["P:1"]
        );
    }

    #[test]
    fn a_press_on_text_selects_text_and_elsewhere_goes_to_objects() {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.reset_for("k");
        s.set_page("k", 0, lines(), None, None);
        assert_eq!(press_target(&s, 0, 100.0, 57.0), PressTarget::Text);
        assert_eq!(
            press_target(&s, 0, 100.0, 80.0),
            PressTarget::Objects,
            "between lines"
        );
        assert_eq!(
            press_target(&s, 0, 400.0, 57.0),
            PressTarget::Objects,
            "beside a line"
        );
        assert_eq!(
            press_target(&s, 1, 100.0, 57.0),
            PressTarget::Objects,
            "page not read"
        );
    }
}
