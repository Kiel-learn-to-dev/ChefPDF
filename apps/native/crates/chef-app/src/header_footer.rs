//! Hộp thoại "Header / Footer" viết tay (TASKS_RUST R5.34; FEATURES F5): ba vùng trái, giữa, phải cho
//! đầu và chân trang, biến như {page} thay theo từng trang. Là thao tác đổi revision nên đi qua
//! `ProcessEvent::ApplyRevision` (hoàn tác như thao tác trang). Logic thuần ở `overlay_model.rs`.
//!
//! Chưa nối: chip chèn biến, xem trước, nhiều đoạn (`sections`), căn lề, chọn font.

use chef_ui::dialog::Width;
use chef_ui::form::{Switch, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::overlay_common::{
    FormCheck, PagesChoice, PagesSel, in_range, is_hex_color, page_selection,
};
use crate::overlay_model::{
    HeaderFooterForm, Margins, Zones, check_margins, header_footer_params, zones_empty,
    zones_problem,
};
use crate::process::{
    Colors, ProcessContext, ProcessEvent, ProcessView, Runner, text_entity, wire,
};
use crate::viewer::Viewer;

const PAGES_SELECT: &str = "hf-pages";
const PAGES_CHOICES: [PagesChoice; 5] = [
    PagesChoice::Current,
    PagesChoice::All,
    PagesChoice::Range,
    PagesChoice::Odd,
    PagesChoice::Even,
];

/// Lỗi đầu tiên của biểu mẫu, dạng khóa i18n con của `overlay.err` (hoặc `zone:<vùng>`).
pub fn check_header_footer(f: &HeaderFooterForm, page_count: usize, current: usize) -> FormCheck {
    if zones_empty(&f.header) && zones_empty(&f.footer) {
        return Err("text");
    }
    if zones_problem(&f.header).is_some() || zones_problem(&f.footer).is_some() {
        return Err("zone");
    }
    if !in_range(f.font_size, 1.0, 200.0) {
        return Err("fontSize");
    }
    if !is_hex_color(&f.color) {
        return Err("color");
    }
    if !in_range(f.opacity, 0.0, 1.0) {
        return Err("opacity");
    }
    if !check_margins(&f.margins) {
        return Err("margins");
    }
    if !(0.0..=1_000_000_000.0).contains(&(f.start_number as f64)) {
        return Err("startNumber");
    }
    page_selection(&f.pages, current, page_count)
        .map(|_| ())
        .map_err(|_| "pages")
}

fn number(text: &str) -> f64 {
    text.trim().replace(',', ".").parse().unwrap_or(f64::NAN)
}

pub struct HeaderFooterDialog {
    ctx: ProcessContext,
    /// header trái, giữa, phải rồi footer trái, giữa, phải.
    zones: [Entity<TextInput>; 6],
    font_size: Entity<TextInput>,
    color: Entity<TextInput>,
    opacity: Entity<TextInput>,
    margins: [Entity<TextInput>; 4],
    date_format: Entity<TextInput>,
    start: Entity<TextInput>,
    range: Entity<TextInput>,
    pages: usize,
    bold: bool,
    skip_first: bool,
    mirror: bool,
    issue: Option<String>,
    bold_focus: FocusHandle,
    skip_focus: FocusHandle,
    mirror_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for HeaderFooterDialog {}

impl ProcessView for HeaderFooterDialog {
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

impl HeaderFooterDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let d = HeaderFooterForm::default();
        let mut subs = Vec::new();
        let initial = [
            &d.header.left,
            &d.header.center,
            &d.header.right,
            &d.footer.left,
            &d.footer.center,
            &d.footer.right,
        ];
        let zones = initial.map(|text| text_entity(cx, &mut subs, text, ""));
        let m = [
            d.margins.top,
            d.margins.bottom,
            d.margins.left,
            d.margins.right,
        ];
        let margins = m.map(|v| text_entity(cx, &mut subs, &v.to_string(), ""));
        Self {
            zones,
            font_size: text_entity(cx, &mut subs, &d.font_size.to_string(), ""),
            color: text_entity(cx, &mut subs, &d.color, ""),
            opacity: text_entity(cx, &mut subs, &d.opacity.to_string(), ""),
            margins,
            date_format: text_entity(cx, &mut subs, &d.date_format, ""),
            start: text_entity(cx, &mut subs, &d.start_number.to_string(), ""),
            range: text_entity(cx, &mut subs, "", t("schemaForm.pagesPlaceholder")),
            pages: 1,
            bold: false,
            skip_first: false,
            mirror: false,
            issue: None,
            bold_focus: cx.focus_handle(),
            skip_focus: cx.focus_handle(),
            mirror_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            ctx,
            _subs: subs,
        }
    }

    fn current_page(&self) -> usize {
        self.ctx.target_pages.first().copied().unwrap_or(0)
    }

    fn form(&self, cx: &gpui::App) -> HeaderFooterForm {
        let z = |i: usize| self.zones[i].read(cx).text().to_string();
        let m = |i: usize| number(self.margins[i].read(cx).text());
        HeaderFooterForm {
            header: Zones {
                left: z(0),
                center: z(1),
                right: z(2),
            },
            footer: Zones {
                left: z(3),
                center: z(4),
                right: z(5),
            },
            font_size: number(self.font_size.read(cx).text()),
            bold: self.bold,
            color: self.color.read(cx).text().trim().to_string(),
            opacity: number(self.opacity.read(cx).text()),
            margins: Margins {
                top: m(0),
                bottom: m(1),
                left: m(2),
                right: m(3),
            },
            date_format: self.date_format.read(cx).text().trim().to_string(),
            skip_first: self.skip_first,
            start_number: number(self.start.read(cx).text()) as i64,
            mirror_odd_even: self.mirror,
            pages: PagesSel {
                choice: PAGES_CHOICES[self.pages.min(PAGES_CHOICES.len() - 1)],
                range: self.range.read(cx).text().to_string(),
            },
            ..HeaderFooterForm::default()
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let form = self.form(cx);
        if let Err(field) = check_header_footer(&form, self.ctx.page_count, self.current_page()) {
            self.issue = Some(if field == "zone" {
                let bad = zones_problem(&form.header)
                    .or_else(|| zones_problem(&form.footer))
                    .map(|(zone, _)| t(&format!("overlay.zone.{zone}")))
                    .unwrap_or_default();
                t_with("overlay.err.zone", &[("zone", &bad)])
            } else {
                t(&format!("overlay.err.{field}"))
            });
            cx.notify();
            return;
        }
        self.issue = None;
        let params = header_footer_params(&form, self.current_page(), self.ctx.page_count);
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "overlay.headerFooter",
            params,
        });
    }

    fn band(&self, band: &str, first: usize, dark: bool) -> impl IntoElement {
        let small = chef_theme::shared::TEXT_SM;
        let mut row = div().flex().gap(px(8.));
        for (i, zone) in ["left", "center", "right"].into_iter().enumerate() {
            row = row.child(
                div().flex_1().child(
                    TextField::new(
                        format!("hf-{band}-{zone}"),
                        t(&format!("overlay.zone.{zone}")),
                        self.zones[first + i].clone(),
                    )
                    .dark(dark),
                ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(small))
                    .child(t(&format!("overlay.band.{band}"))),
            )
            .child(row)
    }
}

impl Render for HeaderFooterDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let running = self.runner.running;

        let pages_focus = select::trigger_focus(PAGES_SELECT, window, cx);
        let on_pages = entity.clone();
        let current = (self.current_page() + 1).to_string();
        let page_count = self.ctx.page_count.to_string();
        let page_labels: Vec<SharedString> = vec![
            SharedString::from(t_with("overlay.pages.current", &[("page", &current)])),
            SharedString::from(t_with("overlay.pages.all", &[("count", &page_count)])),
            SharedString::from(t("overlay.pages.range")),
            SharedString::from(t("overlay.pages.odd")),
            SharedString::from(t("overlay.pages.even")),
        ];
        let mut tab_order = vec![
            pages_focus,
            self.bold_focus.clone(),
            self.skip_focus.clone(),
            self.mirror_focus.clone(),
        ];
        let toggle = |id: &'static str,
                      focus: FocusHandle,
                      label: String,
                      on: bool,
                      set: fn(&mut Self, bool)| {
            let target = entity.clone();
            Switch::new(id, focus, label, on)
                .dark(dark)
                .disabled(running)
                .on_change(move |value, _, cx| {
                    let value = *value;
                    target.update(cx, |me, cx| {
                        set(me, value);
                        cx.notify();
                    });
                })
        };

        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(self.band("header", 0, dark))
            .child(self.band("footer", 3, dark))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div().flex_1().child(
                            TextField::new(
                                "hf-size",
                                t("overlay.look.fontSize"),
                                self.font_size.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            TextField::new("hf-color", t("overlay.look.color"), self.color.clone())
                                .dark(dark),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            TextField::new(
                                "hf-opacity",
                                t("overlay.look.opacity"),
                                self.opacity.clone(),
                            )
                            .dark(dark),
                        ),
                    ),
            )
            .child(toggle(
                "hf-bold",
                self.bold_focus.clone(),
                t("overlay.look.bold"),
                self.bold,
                |me, v| me.bold = v,
            ));

        let mut margins = div().flex().gap(px(8.));
        for (i, key) in ["top", "bottom", "left", "right"].into_iter().enumerate() {
            margins = margins.child(
                div().flex_1().child(
                    TextField::new(
                        format!("hf-margin-{key}"),
                        t(&format!("overlay.margins.{key}")),
                        self.margins[i].clone(),
                    )
                    .dark(dark),
                ),
            );
        }
        main = main
            .child(margins)
            .child(
                TextField::new(
                    "hf-date",
                    t("overlay.hf.dateFormat"),
                    self.date_format.clone(),
                )
                .dark(dark),
            )
            .child(
                TextField::new("hf-start", t("overlay.numbers.start"), self.start.clone())
                    .dark(dark),
            )
            .child(toggle(
                "hf-skip",
                self.skip_focus.clone(),
                t("overlay.hf.skipFirst"),
                self.skip_first,
                |me, v| me.skip_first = v,
            ))
            .child(toggle(
                "hf-mirror",
                self.mirror_focus.clone(),
                t("overlay.hf.mirror"),
                self.mirror,
                |me, v| me.mirror = v,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(small)).child(t("overlay.pages.label")))
                    .child(
                        Select::new(PAGES_SELECT, t("overlay.pages.label"), page_labels)
                            .selected(self.pages)
                            .width(220.0)
                            .dark(dark)
                            .on_change(move |index, _, cx| {
                                on_pages.update(cx, |me, cx| {
                                    me.pages = index;
                                    cx.notify();
                                });
                            }),
                    ),
            );
        if PAGES_CHOICES[self.pages.min(PAGES_CHOICES.len() - 1)] == PagesChoice::Range {
            main = main.child(
                TextField::new("hf-range", t("overlay.pages.rangeText"), self.range.clone())
                    .dark(dark),
            );
        }
        main = main.children(self.issue.clone().map(|text| {
            div()
                .text_size(px(small))
                .text_color(rgba(colors.danger))
                .child(text)
        }));
        tab_order.retain(|_| true);

        let dialog = TaskDialog::new("header-footer-dialog", t("overlay.hf.title"), dark)
            .icon("icons/file-output.svg")
            .size(Width::Md)
            .return_focus(self.return_to.clone())
            .description(t("overlay.hf.description"))
            .child(main)
            .run_label(t("overlay.apply"))
            .can_run(!running)
            .tab_order(tab_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại header/footer. Chỉ `Custom::HeaderFooter` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::HeaderFooter {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| HeaderFooterDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_form_is_valid_and_empty_zones_are_not() {
        assert_eq!(
            check_header_footer(&HeaderFooterForm::default(), 3, 0),
            Ok(())
        );
        let empty = HeaderFooterForm {
            footer: Zones::default(),
            ..HeaderFooterForm::default()
        };
        assert_eq!(check_header_footer(&empty, 3, 0), Err("text"));
    }

    #[test]
    fn bad_template_range_and_margins_are_named() {
        let mut f = HeaderFooterForm::default();
        f.header.center = "{unknown}".into();
        assert_eq!(check_header_footer(&f, 3, 0), Err("zone"));
        let mut f = HeaderFooterForm::default();
        f.margins.top = 500.0;
        assert_eq!(check_header_footer(&f, 3, 0), Err("margins"));
        let f = HeaderFooterForm {
            opacity: f64::NAN,
            ..HeaderFooterForm::default()
        };
        assert_eq!(check_header_footer(&f, 3, 0), Err("opacity"));
        let f = HeaderFooterForm {
            pages: PagesSel {
                choice: PagesChoice::Range,
                range: "99".into(),
            },
            ..HeaderFooterForm::default()
        };
        assert_eq!(check_header_footer(&f, 3, 0), Err("pages"));
    }

    #[test]
    fn every_text_key_exists_in_both_languages() {
        let mut keys: Vec<String> = [
            "overlay.hf.title",
            "overlay.hf.description",
            "overlay.hf.dateFormat",
            "overlay.hf.skipFirst",
            "overlay.hf.mirror",
            "overlay.apply",
            "overlay.numbers.start",
            "overlay.look.fontSize",
            "overlay.look.color",
            "overlay.look.opacity",
            "overlay.look.bold",
            "overlay.pages.label",
            "overlay.pages.current",
            "overlay.pages.all",
            "overlay.pages.range",
            "overlay.pages.odd",
            "overlay.pages.even",
            "overlay.pages.rangeText",
            "schemaForm.pagesPlaceholder",
        ]
        .map(String::from)
        .to_vec();
        for k in ["left", "center", "right"] {
            keys.push(format!("overlay.zone.{k}"));
        }
        for k in ["header", "footer"] {
            keys.push(format!("overlay.band.{k}"));
        }
        for k in ["top", "bottom", "left", "right"] {
            keys.push(format!("overlay.margins.{k}"));
        }
        for k in [
            "text",
            "zone",
            "fontSize",
            "color",
            "opacity",
            "margins",
            "startNumber",
            "pages",
        ] {
            keys.push(format!("overlay.err.{k}"));
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key.as_str()), "{lang:?}: thiếu {key}");
            }
        }
    }
}
