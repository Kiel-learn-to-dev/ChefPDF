//! Hộp thoại "Chỉnh nghiêng" viết tay (TASKS_RUST R8.02, FEATURES L1), thay hộp thoại sinh từ schema của
//! `pageimg.deskew`. Ô góc để trống là tự dò từng trang; có góc là xoay đúng góc đó (độ, ngược chiều kim
//! đồng hồ, như lõi báo). "Dò góc" chạy `pageimg.deskewPreview` chế độ tự dò trên trang xem trước, điền góc
//! dò được vào ô và vẽ ảnh trước/sau; nút −0,1° và +0,1° chỉnh tinh rồi xem lại. Xem trước và áp dụng dùng
//! chung một hàm của lõi (`_deskew_pixels`), và áp dụng gửi đúng góc đang có trong ô, nên kết quả là ảnh đã
//! xem. Áp dụng là một bản sửa của phiên (D117).

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::page_image_tools::{PageChoice, parse_choice};
use crate::page_preview::{self, Picture};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_chain, wire,
};
use crate::viewer::Viewer;

/// Góc lớn nhất lõi nhận (độ).
pub const MAX_ANGLE: f64 = 15.0;
/// Bước chỉnh tinh (độ).
pub const STEP: f64 = 0.1;

/// Góc trong ô: trống là tự dò (`Ok(None)`); nhận dấu phẩy thập phân và dấu trừ "−".
pub fn parse_angle(text: &str) -> Result<Option<f64>, ()> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let v: f64 = t
        .replace(',', ".")
        .replace('\u{2212}', "-")
        .parse()
        .map_err(|_| ())?;
    if v.is_finite() && v.abs() <= MAX_ANGLE {
        Ok(Some(v))
    } else {
        Err(())
    }
}

/// Góc làm tròn 2 chữ số (như lõi), viết với dấu phẩy, bỏ số 0 thừa: 3.1 → "3,1", -0.05 → "-0,05", 0 → "0".
pub fn fmt_angle(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    let mut s = format!("{r:.2}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s.replace('.', ",")
}

/// Cộng `delta` vào góc trong ô (trống là 0), làm tròn 2 chữ số, kẹp trong ±15. Ô sai thì giữ nguyên.
pub fn nudge(text: &str, delta: f64) -> Option<String> {
    let v = parse_angle(text).ok()?.unwrap_or(0.0);
    let next = ((v + delta) * 100.0).round() / 100.0;
    Some(fmt_angle(next.clamp(-MAX_ANGLE, MAX_ANGLE)))
}

/// Tham số `pageimg.deskew`: góc trống là tự dò, có góc là `mode: angle`.
pub fn apply_params(pages: &str, angle: &str, page_count: usize) -> Option<Value> {
    let angle = parse_angle(angle).ok()?;
    let mut m = serde_json::Map::new();
    match angle {
        None => {
            m.insert("mode".into(), json!("auto"));
        }
        Some(a) => {
            m.insert("mode".into(), json!("angle"));
            m.insert("angle".into(), json!((a * 100.0).round() / 100.0));
        }
    }
    match parse_choice(pages, page_count) {
        PageChoice::Invalid => return None,
        PageChoice::Pages(p) => {
            m.insert("pages".into(), json!(p));
        }
        PageChoice::All => {}
    }
    Some(Value::Object(m))
}

/// Tham số `pageimg.deskewPreview` cho trang `page` (0-based).
pub fn preview_params(page: usize, angle: Option<f64>) -> Value {
    match angle {
        None => json!({ "pageIndex": page, "mode": "auto" }),
        Some(a) => {
            json!({ "pageIndex": page, "mode": "angle", "angle": (a * 100.0).round() / 100.0 })
        }
    }
}

/// Lời báo của một hàng kết quả xem trước (`status`, `reason`, `angle`, `confidence`).
pub fn status_text(row: &Value) -> String {
    let angle = row["angle"].as_f64().map(fmt_angle).unwrap_or_default();
    let confidence = row["confidence"]
        .as_f64()
        .map(|c| format!("{:.2}", c).replace('.', ","));
    match (row["status"].as_str(), row["reason"].as_str()) {
        (Some("done"), _) => match confidence {
            Some(c) => t_with(
                "pageimg.deskew.found",
                &[("angle", &angle), ("confidence", &c)],
            ),
            None => t_with("pageimg.deskew.given", &[("angle", &angle)]),
        },
        (_, Some("LOW_CONFIDENCE")) => t_with(
            "pageimg.deskew.lowConfidence",
            &[
                ("angle", &angle),
                ("confidence", &confidence.unwrap_or_default()),
            ],
        ),
        (_, Some("ALREADY_STRAIGHT")) => t("pageimg.deskew.alreadyStraight"),
        (_, Some("NO_CHANGE")) => t("pageimg.deskew.noChange"),
        _ => t("pageimg.adjust.noPicture"),
    }
}

/// Trang xem trước (từ 1 trong ô); trống là trang 1.
fn preview_page(text: &str, page_count: usize) -> Option<usize> {
    crate::page_adjust_dialog::preview_page(text, page_count)
}

pub struct DeskewDialog {
    ctx: ProcessContext,
    pages: Entity<TextInput>,
    angle: Entity<TextInput>,
    preview_page: Entity<TextInput>,
    before: Option<Picture>,
    after: Option<Picture>,
    /// Lời báo của lần xem trước gần nhất (góc dò được, không chắc, đã thẳng).
    note: Option<String>,
    error: Option<String>,
    focus: [FocusHandle; 4],
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for DeskewDialog {}

impl ProcessView for DeskewDialog {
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

/// Nút phụ của hộp thoại (theo thứ tự trong `focus`).
#[derive(Clone, Copy)]
enum Act {
    Detect,
    Minus,
    Plus,
    Preview,
}

impl DeskewDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let pages = cx.new(|cx| TextInput::new(cx, t("pageimg.adjust.pagesPlaceholder")));
        let angle = cx.new(|cx| TextInput::new(cx, t("pageimg.deskew.anglePlaceholder")));
        let preview_page = cx.new(|cx| TextInput::new(cx, "1"));
        if let Some(current) = ctx.target_pages.first().map(|p| (p + 1).to_string()) {
            preview_page.update(cx, |input, cx| input.set_text(&current, cx));
        }
        let mut subs = Vec::new();
        for input in [&pages, &angle, &preview_page] {
            subs.push(
                cx.subscribe(input, |me: &mut Self, _, event: &TextInputEvent, cx| {
                    if *event == TextInputEvent::Changed {
                        me.error = None;
                        cx.notify();
                    }
                }),
            );
        }
        Self {
            ctx,
            pages,
            angle,
            preview_page,
            before: None,
            after: None,
            note: None,
            error: None,
            focus: std::array::from_fn(|_| cx.focus_handle()),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Detect => self.run_preview(true, cx),
            Act::Preview => self.run_preview(false, cx),
            Act::Minus | Act::Plus => {
                let delta = if matches!(act, Act::Plus) {
                    STEP
                } else {
                    -STEP
                };
                let text = self.angle.read(cx).text().to_string();
                match nudge(&text, delta) {
                    Some(next) => {
                        self.angle.update(cx, |input, cx| input.set_text(&next, cx));
                        // Ảnh cũ không còn khớp góc mới: xem lại ngay.
                        self.run_preview(false, cx);
                    }
                    None => {
                        self.error = Some(t("pageimg.deskew.invalidAngle"));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// Xem trước trang đang chọn: `detect` là tự dò rồi điền góc vào ô; không thì dùng góc trong ô
    /// (trống cũng là tự dò, nhưng không điền).
    fn run_preview(&mut self, detect: bool, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = preview_page(self.preview_page.read(cx).text(), self.ctx.page_count)
        else {
            self.error = Some(t("pageimg.adjust.invalidPage"));
            cx.notify();
            return;
        };
        let angle = if detect {
            None
        } else {
            match parse_angle(self.angle.read(cx).text()) {
                Ok(a) => a,
                Err(()) => {
                    self.error = Some(t("pageimg.deskew.invalidAngle"));
                    cx.notify();
                    return;
                }
            }
        };
        self.error = None;
        self.note = None;
        self.before = None;
        self.after = None;
        let ctx = self.ctx.clone();
        let steps = vec![
            ("pageimg.pagePreview", json!({ "pageIndex": page })),
            ("pageimg.deskewPreview", preview_params(page, angle)),
        ];
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            steps,
            |_, ok| {
                let picture = ok.data["previewPath"]
                    .as_str()
                    .and_then(page_preview::decode);
                (picture, ok.data.clone())
            },
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut shots) => {
                        let (after, row) = shots.pop().unwrap_or((None, Value::Null));
                        let (before, _) = shots.pop().unwrap_or((None, Value::Null));
                        match (before, after) {
                            (Some(before), Some(after)) => {
                                me.before = Some(Picture::of(before));
                                me.after = Some(Picture::of(after));
                                me.note = Some(status_text(&row));
                                if detect
                                    && row["status"] == "done"
                                    && let Some(found) = row["angle"].as_f64()
                                {
                                    let text = fmt_angle(found);
                                    me.angle.update(cx, |input, cx| input.set_text(&text, cx));
                                }
                            }
                            _ => me.error = Some(t("pageimg.adjust.noPicture")),
                        }
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn params(&self, cx: &Context<Self>) -> Result<Value, String> {
        if parse_angle(self.angle.read(cx).text()).is_err() {
            return Err(t("pageimg.deskew.invalidAngle"));
        }
        apply_params(
            self.pages.read(cx).text(),
            self.angle.read(cx).text(),
            self.ctx.page_count,
        )
        .ok_or_else(|| t("pageimg.adjust.invalidPages"))
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        match self.params(cx) {
            Ok(params) => cx.emit(ProcessEvent::ApplyRevision {
                op_id: "pageimg.deskew",
                params,
            }),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    fn button(
        &self,
        act: Act,
        id: &'static str,
        label: String,
        variant: Variant,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity();
        Button::new(id, self.focus[act as usize].clone())
            .label(label)
            .variant(variant)
            .size(Size::Sm)
            .dark(self.ctx.dark)
            .disabled(self.runner.running || self.ctx.signed)
            .on_click(move |_, _, cx| entity.update(cx, |me, cx| me.act(act, cx)))
    }
}

fn status(id: &'static str, message: String, colour: u32, small: f32) -> impl IntoElement {
    a11y::register(Registered {
        id: id.into(),
        role: "status",
        name: message.clone(),
        disabled: false,
        focused: false,
        hovered: false,
        checked: None,
        value: None,
        bounds: None,
    });
    div()
        .text_size(px(small))
        .text_color(rgba(colour))
        .child(message)
}

impl Render for DeskewDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.))
            .child(
                div().w(px(220.)).child(
                    TextField::new(
                        "deskew-pages",
                        t("pageimg.adjust.pages"),
                        self.pages.clone(),
                    )
                    .dark(dark),
                ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.adjust.pagesHint")),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div().w(px(160.)).child(
                            TextField::new(
                                "deskew-angle",
                                t("pageimg.deskew.angle"),
                                self.angle.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(self.button(
                        Act::Minus,
                        "deskew-minus",
                        t("pageimg.deskew.minus"),
                        Variant::Ghost,
                        cx,
                    ))
                    .child(self.button(
                        Act::Plus,
                        "deskew-plus",
                        t("pageimg.deskew.plus"),
                        Variant::Ghost,
                        cx,
                    )),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.deskew.angleHint")),
            );

        let mut side = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                TextField::new(
                    "deskew-preview-page",
                    t("pageimg.adjust.previewPage"),
                    self.preview_page.clone(),
                )
                .dark(dark),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(self.button(
                        Act::Detect,
                        "deskew-detect",
                        t("pageimg.deskew.detect"),
                        Variant::Secondary,
                        cx,
                    ))
                    .child(self.button(
                        Act::Preview,
                        "deskew-preview",
                        t("pageimg.adjust.preview"),
                        Variant::Secondary,
                        cx,
                    )),
            );
        if let Some(note) = self.note.clone() {
            side = side.child(status("deskew-note", note, colors.text, small));
        }
        if let Some(message) = self.error.clone() {
            side = side.child(status("deskew-status", message, colors.danger, small));
        }
        side = side.child(page_preview::pair(
            ("deskew-before", &self.before),
            ("deskew-after", &self.after),
            dark,
        ));

        let mut order = vec![
            self.pages.read(cx).focus_handle(cx),
            self.angle.read(cx).focus_handle(cx),
            self.focus[Act::Minus as usize].clone(),
            self.focus[Act::Plus as usize].clone(),
            self.preview_page.read(cx).focus_handle(cx),
        ];
        order.push(self.focus[Act::Detect as usize].clone());
        order.push(self.focus[Act::Preview as usize].clone());
        let can_run = !self.runner.running && !self.ctx.signed && self.params(cx).is_ok();
        let dialog = TaskDialog::new("deskew-dialog", t("pageimg.deskew.title"), dark)
            .icon("icons/rotate-cw.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("pageimg.deskew.description"))
            .child(main)
            .side_width(250.)
            .preview(side)
            .run_label(t("pageimg.deskew.apply"))
            .can_run(can_run)
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại chỉnh nghiêng. Chỉ `Custom::Deskew` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Deskew {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| DeskewDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_parse_with_commas_and_stay_in_range() {
        assert_eq!(parse_angle(""), Ok(None));
        assert_eq!(parse_angle(" 3,05 "), Ok(Some(3.05)));
        assert_eq!(parse_angle("\u{2212}2.5"), Ok(Some(-2.5)));
        assert_eq!(parse_angle("15"), Ok(Some(15.0)));
        assert_eq!(parse_angle("15,01"), Err(()));
        assert_eq!(parse_angle("abc"), Err(()));
    }

    #[test]
    fn nudging_rounds_each_step_and_clamps() {
        assert_eq!(nudge("2,9", STEP).as_deref(), Some("3"));
        assert_eq!(nudge("", -STEP).as_deref(), Some("-0,1"));
        assert_eq!(nudge("3,05", STEP).as_deref(), Some("3,15"));
        assert_eq!(nudge("0,1", -STEP).as_deref(), Some("0"));
        assert_eq!(nudge("14,95", STEP).as_deref(), Some("15"));
        assert_eq!(nudge("-15", -STEP).as_deref(), Some("-15"));
        assert_eq!(nudge("x", STEP), None);
        // Thirty steps of 0.1 never drift into 2.9000000000000004.
        let mut text = String::new();
        for _ in 0..30 {
            text = nudge(&text, STEP).unwrap();
        }
        assert_eq!(text, "3");
    }

    #[test]
    fn apply_sends_auto_or_the_angle_in_the_box() {
        assert_eq!(apply_params("", "", 3), Some(json!({ "mode": "auto" })));
        assert_eq!(
            apply_params("2", "2,9", 3),
            Some(json!({ "mode": "angle", "angle": 2.9, "pages": [1] }))
        );
        assert_eq!(apply_params("9", "", 3), None);
        assert_eq!(apply_params("", "20", 3), None);
        assert_eq!(
            preview_params(1, Some(-0.1)),
            json!({ "pageIndex": 1, "mode": "angle", "angle": -0.1 })
        );
    }

    #[test]
    fn the_preview_row_is_told_in_words() {
        let found = status_text(&json!({ "status": "done", "angle": 3.05, "confidence": 0.91 }));
        assert!(found.contains("3,05") && found.contains("0,91"), "{found}");
        let given = status_text(&json!({ "status": "done", "angle": -0.1, "confidence": null }));
        assert!(given.contains("-0,1"), "{given}");
        let low = status_text(
            &json!({ "status": "review", "reason": "LOW_CONFIDENCE", "angle": 0.0, "confidence": 0.1 }),
        );
        assert_eq!(
            low,
            t_with(
                "pageimg.deskew.lowConfidence",
                &[("angle", "0"), ("confidence", "0,10")]
            )
        );
        assert_eq!(
            status_text(&json!({ "status": "skipped", "reason": "NO_CHANGE", "angle": 0.0 })),
            t("pageimg.deskew.noChange")
        );
    }
}
