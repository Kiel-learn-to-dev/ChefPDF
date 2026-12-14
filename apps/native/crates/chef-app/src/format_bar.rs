//! Hàng định dạng chữ (TASKS_RUST R7.05; FEATURES D14, D9; NOTES D66). Hàng cố định dưới thanh công cụ
//! khi chế độ Sửa chữ bật: Thêm văn bản, Sửa, font, giảm/tăng cỡ và ô cỡ, đậm, nghiêng, căn lề, thụt lề,
//! khoảng dòng, màu. Nó hiện định dạng của đoạn đang chọn và áp từng thay đổi ngay, mỗi thay đổi một bản sửa
//! (Ctrl+Z hoàn tác một thay đổi). Không có vùng chọn thì hàng giữ chỗ, điều khiển tắt, trang không nhảy.
//!
//! Khi khung sửa đang mở mà chữ đã đổi, thay đổi định dạng ghi chữ và kiểu trong một `text.editParagraph`
//! (một bản sửa, chữ đang gõ không mất, D64); chữ chưa đổi thì đóng khung và chỉ đổi kiểu.
//!
//! File này chỉ có logic thuần; viewer vẽ hàng và gọi lõi.

use serde_json::Value;

use crate::text_edit_state::{CommitPlan, ReplacementFont, TextEditState, plan_commit};
use crate::text_paragraph_model::{
    CurrentFormat, FontStrategy, Keep, ParagraphStyle, current_format, edit_paragraph_params,
    style_paragraph_params,
};

/// Chiều cao hàng (px logic).
pub const ROW_H: f32 = 40.0;

/// Căn lề theo thứ tự trong ô chọn (sau mục "chưa rõ" ở chỉ số 0).
pub const ALIGNS: [&str; 4] = ["left", "center", "right", "justify"];

/// Màu nhanh: GPUI không có bảng chọn màu của hệ điều hành; còn ô mã màu `#rrggbb`.
pub const SWATCHES: [&str; 6] = [
    "#000000", "#595959", "#c00000", "#1f4e9c", "#1d7a3a", "#b35900",
];

/// Một thay đổi từ hàng định dạng.
#[derive(Debug, Clone, PartialEq)]
pub enum FormatAction {
    Smaller,
    Bigger,
    Size(f64),
    Bold,
    Italic,
    /// Chỉ số trong `ALIGNS`.
    Align(usize),
    Indent(f64),
    LineSpacing(f64),
    Color(String),
    /// Mã font của `text.listFonts`.
    Font(String),
}

/// Định dạng của đoạn đang chọn (None khi không chọn hay trang chưa đọc).
pub fn selected_format(state: &TextEditState) -> Option<CurrentFormat> {
    let sel = state.selection.as_ref()?;
    current_format(
        state.lines.get(&sel.page_index)?,
        state.paragraphs.get(&sel.page_index)?,
        &sel.paragraph_id,
    )
}

/// Điều khiển tắt: không có đoạn đang chọn, đang chạy một lệnh, hay tài liệu đã ký.
pub fn locked(format: Option<&CurrentFormat>, busy: bool, signed: bool) -> bool {
    format.is_none() || busy || signed
}

/// Kiểu cần đổi cho một thay đổi, và font nếu đổi font. `None` khi không đổi gì (giá trị như cũ, sai).
pub fn style_for(
    format: &CurrentFormat,
    action: &FormatAction,
) -> Option<(ParagraphStyle, Option<String>)> {
    let mut style = ParagraphStyle::default();
    let mut font = None;
    match action {
        FormatAction::Smaller => {
            let size = (format.font_size - 1.0).max(1.0);
            if size == format.font_size {
                return None;
            }
            style.font_size = Keep::Set(size);
        }
        FormatAction::Bigger => style.font_size = Keep::Set(format.font_size + 1.0),
        FormatAction::Size(n) => {
            if n.is_nan() || *n <= 0.0 || *n == format.font_size {
                return None;
            }
            style.font_size = Keep::Set(*n);
        }
        FormatAction::Bold => style.bold = Keep::Set(!format.bold),
        FormatAction::Italic => style.italic = Keep::Set(!format.italic),
        FormatAction::Align(i) => {
            let align = *ALIGNS.get(*i)?;
            if align == format.align {
                return None;
            }
            style.align = Keep::Set(align.to_string());
        }
        FormatAction::Indent(n) => {
            if *n < 0.0 || *n == format.indent {
                return None;
            }
            style.indent = Keep::Set(*n);
        }
        FormatAction::LineSpacing(n) => {
            if n.is_nan() || *n <= 0.0 {
                return None;
            }
            style.line_spacing = Keep::Set(*n);
        }
        FormatAction::Color(c) => {
            let c = parse_hex(c)?;
            let now = format.colour.as_deref().unwrap_or("#000000");
            if c.eq_ignore_ascii_case(now) {
                return None;
            }
            style.color = Keep::Set(c);
        }
        FormatAction::Font(id) => {
            if id.is_empty() {
                return None;
            }
            font = Some(id.clone());
        }
    }
    Some((style, font))
}

/// Lệnh gửi lõi cho một thay đổi định dạng.
#[derive(Debug, Clone, PartialEq)]
pub enum FormatPlan {
    /// `text.styleParagraph`: chỉ kiểu.
    Style(Value),
    /// `text.editParagraph`: chữ đang gõ cùng kiểu mới, một bản sửa.
    EditWithStyle(Value),
}

impl FormatPlan {
    pub fn op_id(&self) -> &'static str {
        match self {
            FormatPlan::Style(_) => "text.styleParagraph",
            FormatPlan::EditWithStyle(_) => "text.editParagraph",
        }
    }

    pub fn params(self) -> Value {
        match self {
            FormatPlan::Style(v) | FormatPlan::EditWithStyle(v) => v,
        }
    }
}

/// Lập lệnh cho một thay đổi trên đoạn đang chọn. Khung sửa đang mở: chữ đã đổi thì ghi chữ cùng kiểu (khung
/// chuyển sang trạng thái đang ghi), chữ chưa đổi thì đóng khung rồi chỉ đổi kiểu.
pub fn plan(state: &mut TextEditState, action: &FormatAction) -> Option<FormatPlan> {
    let format = selected_format(state)?;
    let (style, font) = style_for(&format, action)?;
    let sel = state.selection.clone()?;
    if state.session.is_some() {
        match plan_commit(state) {
            CommitPlan::Write {
                page_index,
                paragraph_id,
                text,
                ..
            } => {
                return Some(FormatPlan::EditWithStyle(edit_paragraph_params(
                    page_index,
                    &paragraph_id,
                    &text,
                    FontStrategy::Auto,
                    font.as_deref(),
                    &style,
                    &Keep::Keep,
                )));
            }
            CommitPlan::Skip => return None,
            CommitPlan::JustClose => {}
        }
    }
    Some(FormatPlan::Style(style_paragraph_params(
        sel.page_index,
        &sel.paragraph_id,
        &style,
        FontStrategy::Auto,
        font.as_deref(),
    )))
}

/// Số từ ô nhập; nhận dấu phẩy thập phân kiểu Việt ("11,5").
pub fn parse_number(text: &str) -> Option<f64> {
    let t = text.trim().replace(',', ".");
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Mã màu `#rrggbb` (nhận cả `rrggbb` và `#rgb`), chữ thường. `None` khi sai.
pub fn parse_hex(text: &str) -> Option<String> {
    let t = text.trim().trim_start_matches('#');
    let full = match t.len() {
        3 => t.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => t.to_string(),
        _ => return None,
    };
    full.chars()
        .all(|c| c.is_ascii_hexdigit())
        .then(|| format!("#{}", full.to_ascii_lowercase()))
}

/// Mục đang chọn của ô căn lề: 0 là "chưa rõ" (một dòng không phân biệt trái với giữa, D58).
pub fn align_index(format: Option<&CurrentFormat>) -> usize {
    format
        .and_then(|f| ALIGNS.iter().position(|a| *a == f.align))
        .map_or(0, |i| i + 1)
}

/// Font của `text.listFonts`: font đi kèm trước, rồi font của máy.
pub fn parse_fonts(data: &Value) -> Vec<ReplacementFont> {
    data.get("fonts")
        .and_then(Value::as_array)
        .map(|fonts| {
            fonts
                .iter()
                .filter_map(|f| {
                    Some(ReplacementFont {
                        id: f.get("id")?.as_str()?.to_string(),
                        family: f.get("family")?.as_str()?.to_string(),
                        style: f
                            .get("style")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        bold: f.get("bold").and_then(Value::as_bool).unwrap_or(false),
                        italic: f.get("italic").and_then(Value::as_bool).unwrap_or(false),
                        source: f.get("source").and_then(Value::as_str).map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Nhãn một font trong ô chọn, như bản Electron: họ, " Bold", " Italic", " · máy" cho font của máy.
pub fn font_label(font: &ReplacementFont, machine: &str) -> String {
    let mut label = font.family.clone();
    if font.bold {
        label.push_str(" Bold");
    }
    if font.italic {
        label.push_str(" Italic");
    }
    if font.source.as_deref() == Some("system") {
        label.push_str(" · ");
        label.push_str(machine);
    }
    label
}

/// Đoạn cần chọn lại sau khi trang đọc lại (mỗi bản sửa đổi mã đoạn): trang, mã cũ, tâm, khoảng chọn.
#[derive(Debug, Clone, PartialEq)]
pub struct Reselect {
    pub page_index: usize,
    pub paragraph_id: String,
    pub centre: Option<[f64; 2]>,
    pub anchor: usize,
    pub caret: usize,
}

/// Ghi lại vùng chọn trước khi bản sửa mới thay dòng (gọi khi dòng cũ còn trong bộ nhớ đệm).
pub fn remember_selection(state: &TextEditState) -> Option<Reselect> {
    let sel = state.selection.as_ref()?;
    Some(Reselect {
        page_index: sel.page_index,
        paragraph_id: sel.paragraph_id.clone(),
        centre: state.centre_of(sel.page_index, &sel.paragraph_id),
        anchor: sel.anchor,
        caret: sel.caret,
    })
}

/// Chọn lại đoạn khi trang của nó vừa đọc xong. Trả `true` nếu đã dùng `reselect`.
pub fn apply_reselect(state: &mut TextEditState, reselect: &Reselect, page: usize) -> bool {
    if reselect.page_index != page {
        return false;
    }
    state.select_after_reload(
        page,
        &reselect.paragraph_id,
        reselect.centre,
        reselect.anchor,
        reselect.caret,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_paragraph_model::{ParagraphInfo, TextLine};

    fn line(id: &str, pid: &str, text: &str, top: f64, bold: bool) -> TextLine {
        TextLine {
            id: id.into(),
            paragraph_id: Some(pid.into()),
            editable: true,
            bbox: [72.0, top, 300.0, top + 12.0],
            text: text.into(),
            font_size: 12.0,
            bold,
            font_name: "Helvetica".into(),
            ..TextLine::default()
        }
    }

    fn state(key: &str, bold: bool) -> TextEditState {
        let mut s = TextEditState::default();
        s.set_active(true);
        s.reset_for(key);
        s.set_page(
            key,
            0,
            vec![
                line("l0", "P0:a:0", "Title", 60.0, false),
                line("l1", "P0:a:1", "First line of it", 100.0, bold),
                line("l2", "P0:a:1", "second line here", 114.0, bold),
            ],
            None,
            Some(vec![
                ParagraphInfo {
                    id: "P0:a:0".into(),
                    align: "left".into(),
                    indent: 0.0,
                },
                ParagraphInfo {
                    id: "P0:a:1".into(),
                    align: "left".into(),
                    indent: 0.0,
                },
            ]),
        );
        s
    }

    fn select_second(s: &mut TextEditState) {
        s.select_at(0, 120.0, 106.0, false, true);
        assert_eq!(
            s.selection.as_ref().map(|x| x.paragraph_id.as_str()),
            Some("P0:a:1")
        );
    }

    #[test]
    fn no_selection_locks_the_row() {
        let s = state("k", false);
        assert!(selected_format(&s).is_none());
        assert!(locked(selected_format(&s).as_ref(), false, false));
        let mut s = s;
        select_second(&mut s);
        let f = selected_format(&s).unwrap();
        assert_eq!(f.font_size, 12.0);
        assert_eq!(f.align, "left", "two lines tell left from centre");
        assert!(!locked(Some(&f), false, false));
        assert!(locked(Some(&f), true, false), "one change at a time");
        assert!(
            locked(Some(&f), false, true),
            "signed documents are not edited"
        );
    }

    #[test]
    fn each_control_changes_only_its_own_field() {
        let mut s = state("k", false);
        select_second(&mut s);
        let f = selected_format(&s).unwrap();
        let bold = style_for(&f, &FormatAction::Bold).unwrap().0;
        assert_eq!(bold.bold, Keep::Set(true));
        assert_eq!(bold.font_size, Keep::Keep);
        assert_eq!(
            style_for(&f, &FormatAction::Bigger).unwrap().0.font_size,
            Keep::Set(13.0)
        );
        assert_eq!(
            style_for(&f, &FormatAction::Smaller).unwrap().0.font_size,
            Keep::Set(11.0)
        );
        assert_eq!(
            style_for(&f, &FormatAction::Align(1)).unwrap().0.align,
            Keep::Set("center".to_string())
        );
        assert_eq!(style_for(&f, &FormatAction::Align(0)), None, "already left");
        assert_eq!(style_for(&f, &FormatAction::Size(12.0)), None, "same size");
        assert_eq!(style_for(&f, &FormatAction::Size(-3.0)), None);
        assert_eq!(style_for(&f, &FormatAction::Indent(-1.0)), None);
        assert_eq!(
            style_for(&f, &FormatAction::LineSpacing(16.0))
                .unwrap()
                .0
                .line_spacing,
            Keep::Set(16.0)
        );
        assert_eq!(
            style_for(&f, &FormatAction::Color("#000".into())),
            None,
            "black is the current colour"
        );
        assert_eq!(
            style_for(&f, &FormatAction::Color("C00000".into()))
                .unwrap()
                .0
                .color,
            Keep::Set("#c00000".to_string())
        );
        let (_, font) = style_for(&f, &FormatAction::Font("bvp-bold".into())).unwrap();
        assert_eq!(font.as_deref(), Some("bvp-bold"));
    }

    #[test]
    fn without_a_box_a_change_is_one_style_paragraph() {
        let mut s = state("k", false);
        select_second(&mut s);
        let plan = plan(&mut s, &FormatAction::Bold).unwrap();
        assert_eq!(plan.op_id(), "text.styleParagraph");
        let v = plan.params();
        assert_eq!(v["paragraphId"], "P0:a:1");
        assert_eq!(v["bold"], true);
        assert_eq!(v["fontSize"], "keep");
        assert_eq!(v["fontStrategy"], "auto");
    }

    #[test]
    fn with_typed_text_in_the_box_text_and_style_go_in_one_edit() {
        let mut s = state("k", false);
        select_second(&mut s);
        let open = s.session_for_selection("doc").unwrap();
        s.open_session(open);
        s.change_session_text("First line of it changed second line here", 10, 10);
        let plan = plan(&mut s, &FormatAction::Italic).unwrap();
        assert_eq!(plan.op_id(), "text.editParagraph");
        let v = plan.params();
        assert_eq!(v["newText"], "First line of it changed second line here");
        assert_eq!(v["italic"], true);
        assert!(
            s.session.as_ref().is_some_and(|x| x.committing),
            "the box waits for the write"
        );
    }

    #[test]
    fn with_unchanged_text_the_box_closes_and_only_the_style_changes() {
        let mut s = state("k", false);
        select_second(&mut s);
        let open = s.session_for_selection("doc").unwrap();
        s.open_session(open);
        let plan = plan(&mut s, &FormatAction::Bold).unwrap();
        assert_eq!(plan.op_id(), "text.styleParagraph");
        assert!(s.session.is_none());
    }

    #[test]
    fn the_paragraph_is_selected_again_after_the_new_revision() {
        let mut s = state("k1", false);
        select_second(&mut s);
        let re = remember_selection(&s).unwrap();
        // New revision: new paragraph ids at the same place.
        s.reset_for("k2");
        s.set_selection(None);
        s.set_page(
            "k2",
            0,
            vec![
                line("m0", "P0:b:0", "Title", 60.0, false),
                line("m1", "P0:b:1", "First line of it", 100.0, true),
                line("m2", "P0:b:1", "second line here", 114.0, true),
            ],
            None,
            Some(vec![ParagraphInfo {
                id: "P0:b:1".into(),
                align: "left".into(),
                indent: 0.0,
            }]),
        );
        assert!(
            !apply_reselect(&mut s, &re, 1),
            "another page is not this one"
        );
        assert!(apply_reselect(&mut s, &re, 0));
        let sel = s.selection.as_ref().unwrap();
        assert_eq!(sel.paragraph_id, "P0:b:1");
        assert_eq!((sel.anchor, sel.caret), (re.anchor, re.caret));
        assert!(
            selected_format(&s).unwrap().bold,
            "the row shows the new state"
        );
    }

    #[test]
    fn numbers_colours_and_fonts_from_inputs() {
        assert_eq!(parse_number(" 11,5 "), Some(11.5));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_hex("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(parse_hex("1f4e9c").as_deref(), Some("#1f4e9c"));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
        for c in SWATCHES {
            assert_eq!(parse_hex(c).as_deref(), Some(c));
        }
        let fonts = parse_fonts(&serde_json::json!({"fonts": [
            {"id": "bvp", "family": "Be Vietnam Pro", "style": "Regular", "bold": false, "italic": false, "source": "bundled"},
            {"id": "arialbd", "family": "Arial", "style": "Bold", "bold": true, "italic": false, "source": "system"},
            {"family": "no id"}
        ]}));
        assert_eq!(fonts.len(), 2);
        assert_eq!(font_label(&fonts[0], "máy"), "Be Vietnam Pro");
        assert_eq!(font_label(&fonts[1], "máy"), "Arial Bold · máy");
    }

    #[test]
    fn align_index_counts_the_unknown_entry_first() {
        let mut s = state("k", false);
        assert_eq!(align_index(None), 0);
        select_second(&mut s);
        assert_eq!(align_index(selected_format(&s).as_ref()), 1, "left");
        s.select_at(0, 80.0, 66.0, false, true);
        assert_eq!(
            align_index(selected_format(&s).as_ref()),
            0,
            "one line: unknown"
        );
    }
}
