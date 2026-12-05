//! Hộp thoại "Chữ ký nháy" viết tay (TASKS_RUST R5.33; FEATURES F6): đóng chữ viết tắt hoặc ảnh chữ ký
//! tắt lên một trong chín vị trí của các trang chọn. Là thao tác đổi revision nên đi qua
//! `ProcessEvent::ApplyRevision` (hoàn tác như mọi thao tác trang).
//! Logic thuần (kiểm tra, tham số) ở `initials_model.rs`.
//!
//! Chưa nối: chọn ảnh từ thư viện chữ ký (R6.07), xem trước vị trí.

use chef_ui::dialog::Width;
use chef_ui::form::{Switch, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::{TaskDialog, display_basename};
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::initials_model::{INITIALS_POSITIONS, InitialsForm, check_initials, initials_params};
use crate::overlay_common::{PagesChoice, PagesSel};
use crate::process::{
    Colors, ProcessContext, ProcessEvent, ProcessView, Runner, text_entity, wire,
};
use crate::viewer::Viewer;

const KIND_SELECT: &str = "initials-kind";
const POSITION_SELECT: &str = "initials-position";
const PAGES_SELECT: &str = "initials-pages";
const PAGES_CHOICES: [PagesChoice; 5] = [
    PagesChoice::Current,
    PagesChoice::All,
    PagesChoice::Range,
    PagesChoice::Odd,
    PagesChoice::Even,
];

pub struct InitialsDialog {
    ctx: ProcessContext,
    image: bool,
    position: usize,
    pages: usize,
    bold: bool,
    multiply: bool,
    path: String,
    text: Entity<TextInput>,
    color: Entity<TextInput>,
    font_size: Entity<TextInput>,
    width: Entity<TextInput>,
    margin: Entity<TextInput>,
    opacity: Entity<TextInput>,
    range: Entity<TextInput>,
    issue: Option<String>,
    bold_focus: FocusHandle,
    multiply_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for InitialsDialog {}

impl ProcessView for InitialsDialog {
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

/// Số thực từ ô nhập; ô trống hoặc sai định dạng cho `NaN` để bước kiểm tra báo lỗi đúng trường.
fn parse_number(text: &str) -> f64 {
    text.trim().replace(',', ".").parse().unwrap_or(f64::NAN)
}

impl InitialsDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let d = InitialsForm::default();
        let mut subs = Vec::new();
        let text = text_entity(cx, &mut subs, &d.text, t("initials.text.empty"));
        let color = text_entity(cx, &mut subs, &d.color, "");
        let font_size = text_entity(cx, &mut subs, &d.font_size.to_string(), "");
        let width = text_entity(cx, &mut subs, &d.width_mm.to_string(), "");
        let margin = text_entity(cx, &mut subs, &d.margin_mm.to_string(), "");
        let opacity = text_entity(cx, &mut subs, &d.opacity.to_string(), "");
        let range = text_entity(cx, &mut subs, "", t("schemaForm.pagesPlaceholder"));
        Self {
            ctx,
            image: false,
            position: INITIALS_POSITIONS
                .iter()
                .position(|p| *p == d.position)
                .unwrap_or(0),
            pages: 1,
            bold: false,
            multiply: false,
            path: String::new(),
            text,
            color,
            font_size,
            width,
            margin,
            opacity,
            range,
            issue: None,
            bold_focus: cx.focus_handle(),
            multiply_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn current_page(&self) -> usize {
        self.ctx.target_pages.first().copied().unwrap_or(0)
    }

    fn form(&self, cx: &gpui::App) -> InitialsForm {
        InitialsForm {
            image: self.image,
            text: self.text.read(cx).text().to_string(),
            path: self.path.clone(),
            position: INITIALS_POSITIONS[self.position.min(INITIALS_POSITIONS.len() - 1)],
            margin_mm: parse_number(self.margin.read(cx).text()),
            width_mm: parse_number(self.width.read(cx).text()),
            font_size: parse_number(self.font_size.read(cx).text()),
            bold: self.bold,
            color: self.color.read(cx).text().trim().to_string(),
            opacity: parse_number(self.opacity.read(cx).text()),
            blend_multiply: self.multiply,
            pages: PagesSel {
                choice: PAGES_CHOICES[self.pages.min(PAGES_CHOICES.len() - 1)],
                range: self.range.read(cx).text().to_string(),
            },
        }
    }

    fn choose_image(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_image(self.ctx.initial_dir.as_deref()) {
            self.path = path.display().to_string();
            self.issue = None;
            cx.notify();
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let form = self.form(cx);
        if let Err(field) = check_initials(&form, self.ctx.page_count, self.current_page()) {
            self.issue = Some(t(&format!("initials.err.{field}")));
            cx.notify();
            return;
        }
        self.issue = None;
        let params = initials_params(&form, self.current_page(), self.ctx.page_count);
        // Đổi revision của tài liệu: viewer chạy qua `begin_edit` để vẽ lại trang và đóng hộp thoại.
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "stamp.initials",
            params,
        });
    }
}

impl Render for InitialsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let running = self.runner.running;
        let label = |key: &str| div().text_size(px(small)).child(t(key));

        let kind_focus = select::trigger_focus(KIND_SELECT, window, cx);
        let on_kind = entity.clone();
        let kind = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label("initials.kind.label"))
            .child(
                Select::new(
                    KIND_SELECT,
                    t("initials.kind.label"),
                    vec![
                        SharedString::from(t("initials.kind.text")),
                        SharedString::from(t("initials.kind.image")),
                    ],
                )
                .selected(usize::from(self.image))
                .width(220.0)
                .dark(dark)
                .on_change(move |index, _, cx| {
                    on_kind.update(cx, |me, cx| {
                        me.image = index == 1;
                        cx.notify();
                    });
                }),
            );

        let mut tab_order = vec![kind_focus];
        let mut main = div().flex().flex_col().w_full().gap(px(12.)).child(kind);

        if self.image {
            let on_pick = entity.clone();
            let pick_focus = cx.focus_handle();
            tab_order.push(pick_focus.clone());
            let shown = if self.path.is_empty() {
                t("initials.none")
            } else {
                display_basename(&self.path).to_string()
            };
            main = main
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            chef_ui::button::Button::new("initials-file", pick_focus)
                                .label(t("initials.image.file"))
                                .size(chef_ui::button::Size::Sm)
                                .dark(dark)
                                .disabled(running)
                                .on_click(move |_, _, cx| {
                                    on_pick.update(cx, |me, cx| me.choose_image(cx));
                                }),
                        )
                        .child(div().text_size(px(small)).child(shown)),
                )
                .child(
                    TextField::new("initials-width", t("initials.width"), self.width.clone())
                        .dark(dark),
                );
        } else {
            let on_bold = entity.clone();
            tab_order.push(self.bold_focus.clone());
            main = main
                .child(
                    TextField::new("initials-text", t("initials.text.label"), self.text.clone())
                        .dark(dark),
                )
                .child(
                    TextField::new(
                        "initials-size",
                        t("initials.fontSize"),
                        self.font_size.clone(),
                    )
                    .dark(dark),
                )
                .child(
                    TextField::new("initials-color", t("initials.color"), self.color.clone())
                        .dark(dark),
                )
                .child(
                    Switch::new(
                        "initials-bold",
                        self.bold_focus.clone(),
                        t("initials.bold"),
                        self.bold,
                    )
                    .dark(dark)
                    .disabled(running)
                    .on_change(move |on, _, cx| {
                        let on = *on;
                        on_bold.update(cx, |me, cx| {
                            me.bold = on;
                            cx.notify();
                        });
                    }),
                );
        }

        let position_focus = select::trigger_focus(POSITION_SELECT, window, cx);
        tab_order.push(position_focus);
        let on_position = entity.clone();
        let positions: Vec<SharedString> = INITIALS_POSITIONS
            .iter()
            .map(|p| SharedString::from(t(&format!("initials.pos.{p}"))))
            .collect();
        let pages_focus = select::trigger_focus(PAGES_SELECT, window, cx);
        tab_order.push(pages_focus);
        let on_pages = entity.clone();
        let page_count = self.ctx.page_count.to_string();
        let current = (self.current_page() + 1).to_string();
        let page_labels: Vec<SharedString> = vec![
            SharedString::from(t_with("overlay.pages.current", &[("page", &current)])),
            SharedString::from(t_with("overlay.pages.all", &[("count", &page_count)])),
            SharedString::from(t("overlay.pages.range")),
            SharedString::from(t("overlay.pages.odd")),
            SharedString::from(t("overlay.pages.even")),
        ];
        let on_multiply = entity;
        tab_order.push(self.multiply_focus.clone());
        main = main
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("initials.position"))
                    .child(
                        Select::new(POSITION_SELECT, t("initials.position"), positions)
                            .selected(self.position)
                            .width(220.0)
                            .dark(dark)
                            .on_change(move |index, _, cx| {
                                on_position.update(cx, |me, cx| {
                                    me.position = index;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                TextField::new("initials-margin", t("initials.margin"), self.margin.clone())
                    .dark(dark),
            )
            .child(
                TextField::new(
                    "initials-opacity",
                    t("initials.opacity"),
                    self.opacity.clone(),
                )
                .dark(dark),
            )
            .child(
                Switch::new(
                    "initials-multiply",
                    self.multiply_focus.clone(),
                    t("initials.multiply"),
                    self.multiply,
                )
                .dark(dark)
                .disabled(running)
                .on_change(move |on, _, cx| {
                    let on = *on;
                    on_multiply.update(cx, |me, cx| {
                        me.multiply = on;
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("overlay.pages.label"))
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
                TextField::new(
                    "initials-range",
                    t("overlay.pages.rangeText"),
                    self.range.clone(),
                )
                .dark(dark),
            );
        }
        main = main.children(self.issue.clone().map(|text| {
            div()
                .text_size(px(small))
                .text_color(rgba(colors.danger))
                .child(text)
        }));

        let dialog = TaskDialog::new("initials-dialog", t("initials.title"), dark)
            .icon("icons/file-output.svg")
            .size(Width::Md)
            .return_focus(self.return_to.clone())
            .description(t("initials.description"))
            .child(main)
            .run_label(t("initials.run"))
            .can_run(!running)
            .tab_order(tab_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại chữ ký nháy. Chỉ `Custom::Initials` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Initials {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| InitialsDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_accept_comma_and_reject_blank() {
        assert_eq!(parse_number(" 2,5 "), 2.5);
        assert!(parse_number("").is_nan());
        assert!(parse_number("abc").is_nan());
    }

    #[test]
    fn every_text_key_exists_in_both_languages() {
        let mut keys = vec![
            "initials.title",
            "initials.description",
            "initials.run",
            "initials.job",
            "initials.none",
            "initials.kind.label",
            "initials.kind.text",
            "initials.kind.image",
            "initials.text.label",
            "initials.text.empty",
            "initials.color",
            "initials.fontSize",
            "initials.bold",
            "initials.opacity",
            "initials.multiply",
            "initials.image.file",
            "initials.width",
            "initials.position",
            "initials.margin",
            "overlay.pages.label",
            "overlay.pages.current",
            "overlay.pages.all",
            "overlay.pages.range",
            "overlay.pages.odd",
            "overlay.pages.even",
            "overlay.pages.rangeText",
            "schemaForm.pagesPlaceholder",
        ];
        let pos: Vec<String> = INITIALS_POSITIONS
            .iter()
            .map(|p| format!("initials.pos.{p}"))
            .collect();
        let errs: Vec<String> = [
            "text", "fontSize", "path", "widthMm", "marginMm", "color", "opacity", "pages",
        ]
        .iter()
        .map(|f| format!("initials.err.{f}"))
        .collect();
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys
                .iter()
                .copied()
                .chain(pos.iter().map(String::as_str))
                .chain(errs.iter().map(String::as_str))
            {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
        keys.clear();
    }
}
