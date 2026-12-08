//! Hộp thoại "Sửa đoạn văn bản" viết tay (TASKS_RUST R7.04, R7.06; FEATURES D9, D8): đọc các đoạn của
//! trang đang xem bằng `text.getLines`, chọn một đoạn, sửa chữ và kiểu (căn lề, cỡ, đậm, nghiêng) rồi
//! áp bằng `text.editParagraph` qua `ApplyRevision` (có hoàn tác). Lõi tự xuống dòng lại và chọn font
//! (dùng lại font gốc khi còn đủ ký tự, thiếu thì thay font gần giống).
//!
//! Đây là cách sửa đoạn bằng hộp thoại; sửa trực tiếp trên trang (nhấp vào chữ, con trỏ trên trang,
//! hàng định dạng R7.05) chưa làm. Ô chữ một dòng: ngắt dòng cứng `\n` chưa nhập được.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::text_edit_model::read_lines;
use crate::text_paragraph_model::{
    FontStrategy, Keep, ParagraphInfo, ParagraphStyle, TextLine, current_format,
    edit_paragraph_params, paragraph_lines, paragraph_text,
};
use crate::viewer::Viewer;

/// Số đoạn tối đa liệt kê (trang rất nhiều đoạn vẫn gọn).
const MAX_PARAGRAPHS: usize = 40;
/// Số ký tự đầu của đoạn hiện trong danh sách.
const PREVIEW_CHARS: usize = 60;

/// Giá trị căn lề theo thứ tự nút: giữ, trái, giữa, phải, đều.
const ALIGNS: [&str; 5] = ["keep", "left", "center", "right", "justify"];

/// Một đoạn trong danh sách.
#[derive(Debug, Clone, PartialEq)]
pub struct ParaRow {
    pub id: String,
    pub preview: String,
    pub line_count: usize,
}

/// Các đoạn sửa được của một trang, theo thứ tự lõi trả (thứ tự đọc), bỏ đoạn không có chữ.
pub fn paragraph_rows(lines: &[TextLine], paragraphs: &[ParagraphInfo]) -> Vec<ParaRow> {
    paragraphs
        .iter()
        .filter_map(|p| {
            let text = paragraph_text(lines, &p.id);
            if text.trim().is_empty() {
                return None;
            }
            let preview: String = text.chars().take(PREVIEW_CHARS).collect();
            let preview = if text.chars().count() > PREVIEW_CHARS {
                format!("{preview}…")
            } else {
                preview
            };
            Some(ParaRow {
                id: p.id.clone(),
                preview,
                line_count: paragraph_lines(lines, &p.id).len(),
            })
        })
        .collect()
}

/// Đọc `paragraphs` của `text.getLines`.
pub fn read_paragraphs(data: &Value) -> Vec<ParagraphInfo> {
    data.get("paragraphs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some(ParagraphInfo {
                id: p.get("id")?.as_str()?.to_string(),
                align: p
                    .get("align")
                    .and_then(Value::as_str)
                    .unwrap_or("left")
                    .to_string(),
                indent: p.get("indent").and_then(Value::as_f64).unwrap_or(0.0),
            })
        })
        .collect()
}

/// Cỡ chữ từ ô nhập: rỗng là giữ; số hợp lệ (> 0) là đặt; còn lại là `Err`.
pub fn parse_size(text: &str) -> Result<Keep<f64>, ()> {
    let text = text.trim().replace(',', ".");
    if text.is_empty() {
        return Ok(Keep::Keep);
    }
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 && v <= 1000.0 => Ok(Keep::Set(v)),
        _ => Err(()),
    }
}

/// Kiểu để gửi: chỉ trường người dùng đã đổi mới `Set`, còn lại `Keep`.
pub fn build_style(
    align_index: usize,
    size: Keep<f64>,
    bold: bool,
    italic: bool,
    original: (bool, bool),
) -> ParagraphStyle {
    ParagraphStyle {
        align: match ALIGNS.get(align_index).copied().unwrap_or("keep") {
            "keep" => Keep::Keep,
            other => Keep::Set(other.to_string()),
        },
        font_size: size,
        bold: if bold != original.0 {
            Keep::Set(bold)
        } else {
            Keep::Keep
        },
        italic: if italic != original.1 {
            Keep::Set(italic)
        } else {
            Keep::Keep
        },
        ..ParagraphStyle::default()
    }
}

pub struct ParagraphDialog {
    ctx: ProcessContext,
    page: usize,
    lines: Vec<TextLine>,
    infos: Vec<ParagraphInfo>,
    /// None: đang đọc trang.
    rows: Option<Vec<ParaRow>>,
    selected: Option<usize>,
    text: Entity<TextInput>,
    size: Entity<TextInput>,
    align: usize,
    bold: bool,
    italic: bool,
    /// Đậm và nghiêng ban đầu của đoạn đang chọn.
    original: (bool, bool),
    error: Option<String>,
    need_load: bool,
    row_focus: Vec<FocusHandle>,
    align_focus: Vec<FocusHandle>,
    bold_focus: FocusHandle,
    italic_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for ParagraphDialog {}

impl ProcessView for ParagraphDialog {
    fn runner(&self) -> &Runner {
        &self.runner
    }

    fn runner_mut(&mut self) -> &mut Runner {
        &mut self.runner
    }

    fn context(&self) -> &ProcessContext {
        &self.ctx
    }
}

impl ParagraphDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let page = ctx.target_pages.first().copied().unwrap_or(0);
        Self {
            ctx,
            page,
            lines: Vec::new(),
            infos: Vec::new(),
            rows: None,
            selected: None,
            text: cx.new(|cx| TextInput::new(cx, t("paraEdit.text"))),
            size: cx.new(|cx| TextInput::new(cx, "")),
            align: 0,
            bold: false,
            italic: false,
            original: (false, false),
            error: None,
            need_load: true,
            row_focus: Vec::new(),
            align_focus: (0..ALIGNS.len()).map(|_| cx.focus_handle()).collect(),
            bold_focus: cx.focus_handle(),
            italic_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        }
    }

    /// `text.getLines` của trang đang xem; không đổi tài liệu.
    fn load(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        let ctx = self.ctx.clone();
        let page = self.page;
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "text.getLines",
            json!({"pageIndex": page}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        me.lines = read_lines(&ok.data);
                        me.infos = read_paragraphs(&ok.data);
                        let mut rows = paragraph_rows(&me.lines, &me.infos);
                        rows.truncate(MAX_PARAGRAPHS);
                        me.row_focus = rows.iter().map(|_| cx.focus_handle()).collect();
                        me.rows = Some(rows);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
                        me.rows = Some(Vec::new());
                        me.error = Some(message);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.as_ref().and_then(|r| r.get(index)).cloned() else {
            return;
        };
        self.selected = Some(index);
        let text = paragraph_text(&self.lines, &row.id);
        self.text.update(cx, |input, cx| input.set_text(&text, cx));
        self.size.update(cx, |input, cx| input.set_text("", cx));
        self.align = 0;
        if let Some(format) = current_format(&self.lines, &self.infos, &row.id) {
            self.bold = format.bold;
            self.italic = format.italic;
            self.original = (format.bold, format.italic);
        }
        self.error = None;
        cx.notify();
    }

    fn can_run(&self) -> bool {
        !self.runner.running && self.selected.is_some()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run() {
            return;
        }
        let Some(row) = self
            .selected
            .and_then(|i| self.rows.as_ref().and_then(|r| r.get(i)))
            .cloned()
        else {
            return;
        };
        let Ok(size) = parse_size(self.size.read(cx).text()) else {
            self.error = Some(t("paraEdit.badSize"));
            cx.notify();
            return;
        };
        let style = build_style(self.align, size, self.bold, self.italic, self.original);
        let new_text = self.text.read(cx).text().to_string();
        let params = edit_paragraph_params(
            self.page,
            &row.id,
            &new_text,
            FontStrategy::Auto,
            None,
            &style,
            &Keep::Keep,
        );
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "text.editParagraph",
            params,
        });
    }
}

impl Render for ParagraphDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_load {
            self.need_load = false;
            self.load(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let mut main = div().flex().flex_col().w_full().gap(px(12.));
        match &self.rows {
            None => {
                main = main.child(div().text_size(px(small)).child(t("paraEdit.loading")));
            }
            Some(rows) if rows.is_empty() => {
                main = main.child(div().text_size(px(small)).child(t("paraEdit.none")));
            }
            Some(rows) => {
                main = main.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("paraEdit.pick")),
                );
                let mut list = div().flex().flex_col().gap(px(4.));
                for (index, row) in rows.iter().enumerate() {
                    let on = entity.clone();
                    let label = format!(
                        "{} · {}",
                        row.preview,
                        t_with("paraEdit.lines", &[("count", &row.line_count.to_string())])
                    );
                    list = list.child(
                        Button::new(format!("para-row-{index}"), self.row_focus[index].clone())
                            .label(label)
                            .variant(if self.selected == Some(index) {
                                Variant::Primary
                            } else {
                                Variant::Ghost
                            })
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                on.update(cx, |me, cx| me.select(index, cx));
                            }),
                    );
                }
                main = main.child(list);
            }
        }
        if self.selected.is_some() {
            let align_items = [
                "paraEdit.alignKeep",
                "paraEdit.alignLeft",
                "paraEdit.alignCenter",
                "paraEdit.alignRight",
                "paraEdit.alignJustify",
            ]
            .iter()
            .enumerate()
            .map(|(i, key)| {
                ToggleItem::new(
                    ("para-align", i as u32),
                    self.align_focus[i].clone(),
                    t(key),
                )
            })
            .collect::<Vec<_>>();
            let on_align = entity.clone();
            let on_bold = entity.clone();
            let on_italic = entity.clone();
            main = main
                .child(
                    TextField::new("para-text", t("paraEdit.text"), self.text.clone()).dark(dark),
                )
                .child(
                    ToggleGroup::new("para-align", t("paraEdit.align"), align_items)
                        .selected(self.align)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            on_align.update(cx, |me, cx| {
                                me.align = i;
                                cx.notify();
                            });
                        }),
                )
                .child(
                    TextField::new("para-size", t("paraEdit.size"), self.size.clone()).dark(dark),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(16.))
                        .child(
                            Checkbox::new(
                                "para-bold",
                                self.bold_focus.clone(),
                                t("paraEdit.bold"),
                                if self.bold {
                                    CheckState::Checked
                                } else {
                                    CheckState::Unchecked
                                },
                            )
                            .dark(dark)
                            .on_change(move |state, _, cx| {
                                let on = *state == CheckState::Checked;
                                on_bold.update(cx, |me, cx| {
                                    me.bold = on;
                                    cx.notify();
                                });
                            }),
                        )
                        .child(
                            Checkbox::new(
                                "para-italic",
                                self.italic_focus.clone(),
                                t("paraEdit.italic"),
                                if self.italic {
                                    CheckState::Checked
                                } else {
                                    CheckState::Unchecked
                                },
                            )
                            .dark(dark)
                            .on_change(move |state, _, cx| {
                                let on = *state == CheckState::Checked;
                                on_italic.update(cx, |me, cx| {
                                    me.italic = on;
                                    cx.notify();
                                });
                            }),
                        ),
                );
        }
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        let mut order = self.row_focus.clone();
        if self.selected.is_some() {
            order.push(self.text.read(cx).focus_handle(cx));
            order.extend(self.align_focus.iter().cloned());
            order.push(self.size.read(cx).focus_handle(cx));
            order.push(self.bold_focus.clone());
            order.push(self.italic_focus.clone());
        }
        let dialog = TaskDialog::new("paragraph-dialog", t("paraEdit.title"), dark)
            .icon("icons/type.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("paraEdit.description"))
            .child(main)
            .run_label(t("paraEdit.apply"))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại sửa đoạn. Chỉ `Custom::EditParagraph` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::EditParagraph {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| ParagraphDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, para: &str, y: f64, text: &str) -> TextLine {
        TextLine {
            id: id.into(),
            paragraph_id: Some(para.into()),
            editable: true,
            bbox: [10.0, y, 200.0, y + 12.0],
            text: text.into(),
            font_size: 12.0,
            ..TextLine::default()
        }
    }

    fn info(id: &str) -> ParagraphInfo {
        ParagraphInfo {
            id: id.into(),
            align: "left".into(),
            indent: 0.0,
        }
    }

    #[test]
    fn rows_join_lines_and_skip_empty_paragraphs() {
        let lines = vec![
            line("l1", "P0:x:0", 10.0, "Dòng một"),
            line("l2", "P0:x:0", 24.0, "dòng hai"),
            line("l3", "P0:x:1", 60.0, "   "),
        ];
        let rows = paragraph_rows(&lines, &[info("P0:x:0"), info("P0:x:1")]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].preview, "Dòng một dòng hai");
        assert_eq!(rows[0].line_count, 2);
    }

    #[test]
    fn long_preview_is_cut_on_a_char_boundary() {
        let text = "ễ".repeat(PREVIEW_CHARS + 5);
        let lines = vec![line("l1", "P0:x:0", 10.0, &text)];
        let rows = paragraph_rows(&lines, &[info("P0:x:0")]);
        assert_eq!(rows[0].preview.chars().count(), PREVIEW_CHARS + 1);
        assert!(rows[0].preview.ends_with('…'));
    }

    #[test]
    fn size_parses_keep_set_and_rejects_bad_input() {
        assert_eq!(parse_size(""), Ok(Keep::Keep));
        assert_eq!(parse_size(" 11,5 "), Ok(Keep::Set(11.5)));
        assert_eq!(parse_size("14"), Ok(Keep::Set(14.0)));
        assert!(parse_size("0").is_err());
        assert!(parse_size("-3").is_err());
        assert!(parse_size("abc").is_err());
        assert!(parse_size("inf").is_err());
        assert!(parse_size("5000").is_err());
    }

    #[test]
    fn style_sets_only_what_changed() {
        let none = build_style(0, Keep::Keep, true, false, (true, false));
        assert_eq!(none, ParagraphStyle::default());
        let some = build_style(3, Keep::Set(14.0), false, true, (true, false));
        assert_eq!(some.align, Keep::Set("right".to_string()));
        assert_eq!(some.font_size, Keep::Set(14.0));
        assert_eq!(some.bold, Keep::Set(false));
        assert_eq!(some.italic, Keep::Set(true));
    }

    #[test]
    fn paragraphs_read_from_core_payload() {
        let data = json!({"paragraphs": [
            {"id": "P0:a:0", "align": "center", "indent": 18.0},
            {"id": "P0:a:1"},
            {"align": "left"}
        ]});
        let list = read_paragraphs(&data);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].align, "center");
        assert_eq!(list[0].indent, 18.0);
        assert_eq!(list[1].align, "left");
    }

    #[test]
    fn edit_params_follow_core_schema() {
        let style = build_style(1, Keep::Set(13.0), true, false, (false, false));
        let params = edit_paragraph_params(
            2,
            "P2:a:0",
            "Nội dung mới",
            FontStrategy::Auto,
            None,
            &style,
            &Keep::Keep,
        );
        assert_eq!(params["pageIndex"], 2);
        assert_eq!(params["newText"], "Nội dung mới");
        assert_eq!(params["align"], "left");
        assert_eq!(params["fontSize"], 13.0);
        assert_eq!(params["bold"], true);
        assert_eq!(params["italic"], "keep");
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "paraEdit.title",
            "paraEdit.description",
            "paraEdit.loading",
            "paraEdit.none",
            "paraEdit.pick",
            "paraEdit.lines",
            "paraEdit.text",
            "paraEdit.align",
            "paraEdit.alignKeep",
            "paraEdit.alignLeft",
            "paraEdit.alignCenter",
            "paraEdit.alignRight",
            "paraEdit.alignJustify",
            "paraEdit.size",
            "paraEdit.bold",
            "paraEdit.italic",
            "paraEdit.apply",
            "paraEdit.badSize",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
