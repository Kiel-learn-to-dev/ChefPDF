//! Hộp thoại "Tìm & thay thế" viết tay (TASKS_RUST R7.10, FEATURES D10), như `FindReplaceDialog` của bản
//! Electron: ô tìm và ô thay, bốn tùy chọn (hoa thường, bỏ qua dấu, nguyên từ, biểu thức chính quy), phạm
//! vi trang; "Xem trước" chạy `text.findReplace` với `preview` (không đổi tệp) và đếm số chỗ, liệt kê theo
//! trang; "Thay tất cả" là một `text.findReplace` qua `ApplyRevision` (một bản sửa, có hoàn tác). Lõi thay
//! mọi chỗ trong phạm vi (không chọn từng chỗ). Ctrl+H mở hộp thoại.

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::find_replace_model::{
    Data, FindForm, FormError, build_params, group_by_page, parse_data, validate_form,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::viewer::Viewer;

/// Số chỗ khớp tối đa liệt kê trong xem trước (con số đếm vẫn là tất cả).
const MAX_LISTED: usize = 60;

/// Khóa lời báo của một lỗi form.
pub fn form_error_key(e: FormError) -> &'static str {
    match e {
        FormError::FindRequired => "findReplace.err.FIND_REQUIRED",
        FormError::InvalidRegex => "findReplace.err.INVALID_REGEX",
        FormError::PageRange => "findReplace.err.PAGE_RANGE",
    }
}

/// Dòng đếm của xem trước: "Tìm thấy N kết quả." hay "Không tìm thấy chữ nào.".
pub fn found_text(d: &Data) -> String {
    if d.matches.is_empty() {
        t("findReplace.none")
    } else {
        t_with(
            "findReplace.found",
            &[("count", &d.matches.len().to_string())],
        )
    }
}

/// Các dòng liệt kê: tiêu đề trang rồi "trước → sau"; dòng bị bỏ qua kèm lý do.
pub fn listed_rows(d: &Data) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut shown = 0;
    for (page, matches) in group_by_page(&d.matches) {
        if shown >= MAX_LISTED {
            break;
        }
        out.push((
            true,
            t_with("findReplace.page", &[("page", &(page + 1).to_string())]),
        ));
        for m in matches {
            if shown >= MAX_LISTED {
                break;
            }
            out.push((false, format!("{} → {}", m.before, m.after)));
            shown += 1;
        }
    }
    for (page, _, reason) in &d.skipped {
        let why = if reason == "ARTIFACT" {
            t("findReplace.skip.ARTIFACT")
        } else {
            reason.clone()
        };
        out.push((
            false,
            format!(
                "{} · {}: {why}",
                t("findReplace.skipped"),
                t_with("findReplace.page", &[("page", &(page + 1).to_string())])
            ),
        ));
    }
    out
}

pub struct FindReplaceDialog {
    ctx: ProcessContext,
    find: Entity<TextInput>,
    replace: Entity<TextInput>,
    range: Entity<TextInput>,
    case_sensitive: bool,
    ignore_diacritics: bool,
    whole_word: bool,
    regex: bool,
    only_pages: bool,
    /// Kết quả xem trước của form hiện tại; đổi form là bỏ.
    preview: Option<Data>,
    error: Option<String>,
    option_focus: [FocusHandle; 5],
    preview_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for FindReplaceDialog {}

impl ProcessView for FindReplaceDialog {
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

impl FindReplaceDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| TextInput::new(cx, ""));
        let replace = cx.new(|cx| TextInput::new(cx, ""));
        let range = cx.new(|cx| TextInput::new(cx, t("findReplace.scope.placeholder")));
        let first = ctx.target_pages.first().map(|p| (p + 1).to_string());
        if let Some(first) = first {
            range.update(cx, |input, cx| input.set_text(&first, cx));
        }
        let subs = [&find, &replace, &range]
            .into_iter()
            .map(|input| {
                cx.subscribe(
                    input,
                    |me: &mut Self, _, event: &TextInputEvent, cx| match event {
                        TextInputEvent::Changed => me.form_changed(cx),
                        TextInputEvent::Submit => me.run_preview(cx),
                        _ => {}
                    },
                )
            })
            .collect();
        Self {
            ctx,
            find,
            replace,
            range,
            case_sensitive: false,
            ignore_diacritics: false,
            whole_word: false,
            regex: false,
            only_pages: false,
            preview: None,
            error: None,
            option_focus: std::array::from_fn(|_| cx.focus_handle()),
            preview_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn form(&self, cx: &Context<Self>) -> FindForm {
        FindForm {
            find: self.find.read(cx).text().to_string(),
            replace: self.replace.read(cx).text().to_string(),
            case_sensitive: self.case_sensitive,
            ignore_diacritics: self.ignore_diacritics,
            whole_word: self.whole_word,
            regex: self.regex,
            only_pages: self.only_pages,
            page_range: self.range.read(cx).text().to_string(),
        }
    }

    fn form_changed(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        self.error = None;
        cx.notify();
    }

    /// Tham số hợp lệ của form, hay lời báo lỗi.
    fn params(&mut self, preview: bool, cx: &mut Context<Self>) -> Option<serde_json::Value> {
        let form = self.form(cx);
        if let Some(e) = validate_form(&form, self.ctx.page_count, &|_| true) {
            self.error = Some(t(form_error_key(e)));
            cx.notify();
            return None;
        }
        Some(build_params(&form, self.ctx.page_count, preview))
    }

    fn run_preview(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let Some(params) = self.params(true, cx) else {
            return;
        };
        self.error = None;
        self.preview = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "text.findReplace",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => me.preview = Some(parse_data(&ok.data)),
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn can_run(&self, cx: &Context<Self>) -> bool {
        !self.runner.running && !self.find.read(cx).text().is_empty()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run(cx) {
            return;
        }
        let Some(params) = self.params(false, cx) else {
            return;
        };
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "text.findReplace",
            params,
        });
    }

    fn option(
        &self,
        index: usize,
        id: &'static str,
        key: &'static str,
        on: bool,
        set: fn(&mut Self, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity();
        Checkbox::new(
            id,
            self.option_focus[index].clone(),
            t(key),
            if on {
                CheckState::Checked
            } else {
                CheckState::Unchecked
            },
        )
        .dark(self.ctx.dark)
        .on_change(move |state, _, cx| {
            let on = *state == CheckState::Checked;
            entity.update(cx, |me, cx| {
                set(me, on);
                me.form_changed(cx);
            });
        })
    }
}

impl Render for FindReplaceDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let entity = cx.entity();

        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(TextField::new("fr-find", t("findReplace.find"), self.find.clone()).dark(dark))
            .child(
                TextField::new("fr-replace", t("findReplace.replace"), self.replace.clone())
                    .dark(dark),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .child(self.option(
                        0,
                        "fr-case",
                        "findReplace.opt.case",
                        self.case_sensitive,
                        |me, on| me.case_sensitive = on,
                        cx,
                    ))
                    .child(self.option(
                        1,
                        "fr-diacritics",
                        "findReplace.opt.diacritics",
                        self.ignore_diacritics,
                        |me, on| me.ignore_diacritics = on,
                        cx,
                    ))
                    .child(self.option(
                        2,
                        "fr-word",
                        "findReplace.opt.word",
                        self.whole_word,
                        |me, on| me.whole_word = on,
                        cx,
                    ))
                    .child(self.option(
                        3,
                        "fr-regex",
                        "findReplace.opt.regex",
                        self.regex,
                        |me, on| me.regex = on,
                        cx,
                    )),
            )
            .child(self.option(
                4,
                "fr-pages",
                "findReplace.scope.pages",
                self.only_pages,
                |me, on| me.only_pages = on,
                cx,
            ));
        if self.only_pages {
            main = main.child(
                TextField::new("fr-range", t("findReplace.scope.range"), self.range.clone())
                    .dark(dark),
            );
        }
        main = main.child(
            div()
                .text_size(px(small))
                .text_color(rgba(colors.muted))
                .child(t("findReplace.scope.hint")),
        );
        let on_preview = entity.clone();
        main = main.child(
            div().child(
                Button::new("fr-preview", self.preview_focus.clone())
                    .label(t("findReplace.preview"))
                    .variant(Variant::Secondary)
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running || self.find.read(cx).text().is_empty())
                    .on_click(move |_, _, cx| on_preview.update(cx, |me, cx| me.run_preview(cx))),
            ),
        );
        let status = match (&self.error, &self.preview) {
            (Some(message), _) => Some((message.clone(), true)),
            (None, Some(data)) => Some((found_text(data), false)),
            _ => None,
        };
        if let Some((text, is_error)) = status {
            a11y::register(Registered {
                id: "fr-status".into(),
                role: "status",
                name: text.clone(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: None,
                bounds: None,
            });
            main = main.child(
                div()
                    .id("fr-status")
                    .text_size(px(small))
                    .text_color(rgba(if is_error { colors.danger } else { colors.text }))
                    .child(text),
            );
        }
        if let Some(data) = &self.preview {
            let mut list = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .max_h(px(220.))
                .overflow_hidden();
            for (heading, text) in listed_rows(data) {
                list = list.child(
                    div()
                        .text_size(px(small))
                        .when(heading, |d| {
                            d.font_weight(gpui::FontWeight::SEMIBOLD).mt(px(4.))
                        })
                        .when(!heading, |d| d.pl(px(12.)).text_color(rgba(colors.muted)))
                        .child(text),
                );
            }
            main = main.child(list);
        }

        let mut order = vec![
            self.find.read(cx).focus_handle(cx),
            self.replace.read(cx).focus_handle(cx),
        ];
        order.extend(self.option_focus.iter().cloned());
        if self.only_pages {
            order.push(self.range.read(cx).focus_handle(cx));
        }
        order.push(self.preview_focus.clone());
        let dialog = TaskDialog::new("find-replace-dialog", t("findReplace.title"), dark)
            .icon("icons/replace.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("findReplace.desc"))
            .child(main)
            .run_label(t("findReplace.replaceAll"))
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại tìm và thay. Chỉ `Custom::FindReplace` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::FindReplace {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| FindReplaceDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data() -> Data {
        parse_data(&json!({
            "preview": true, "replaced": 0,
            "matches": [
                {"pageIndex": 1, "lineId": "a", "before": "Công ty ABC", "after": "Công ty Hoa Sen", "rect": [1,2,3,4]},
                {"pageIndex": 0, "lineId": "b", "before": "Công ty ABC", "after": "Công ty Hoa Sen", "rect": [1,2,3,4]},
                {"pageIndex": 1, "lineId": "c", "before": "công ty abc", "after": "Công ty Hoa Sen", "rect": [1,2,3,4]}
            ],
            "skipped": [{"pageIndex": 3, "lineId": "w", "reason": "ARTIFACT"}]
        }))
    }

    #[test]
    fn the_preview_counts_every_match() {
        assert_eq!(
            found_text(&data()),
            t_with("findReplace.found", &[("count", "3")])
        );
        assert_eq!(
            found_text(&parse_data(&json!({"matches": []}))),
            t("findReplace.none")
        );
    }

    #[test]
    fn matches_are_listed_by_page_then_skipped_lines() {
        let page = |n: &str| t_with("findReplace.page", &[("page", n)]);
        let rows = listed_rows(&data());
        assert_eq!(rows[0], (true, page("1")));
        assert_eq!(rows[1], (false, "Công ty ABC → Công ty Hoa Sen".into()));
        assert_eq!(rows[2], (true, page("2")));
        assert_eq!(rows[4], (false, "công ty abc → Công ty Hoa Sen".into()));
        assert!(rows[5].1.contains(&page("4")), "{:?}", rows[5]);
        assert!(
            rows[5].1.contains(&t("findReplace.skip.ARTIFACT")),
            "{:?}",
            rows[5]
        );
    }

    #[test]
    fn form_errors_have_messages_in_both_languages() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for e in [
                FormError::FindRequired,
                FormError::InvalidRegex,
                FormError::PageRange,
            ] {
                assert!(catalog.contains_key(form_error_key(e)), "{lang:?}: {e:?}");
            }
            for key in [
                "findReplace.title",
                "findReplace.desc",
                "findReplace.find",
                "findReplace.replace",
                "findReplace.preview",
                "findReplace.replaceAll",
                "findReplace.found",
                "findReplace.none",
                "findReplace.done",
                "findReplace.substituted",
            ] {
                assert!(catalog.contains_key(key), "{lang:?}: {key}");
            }
        }
    }
}
