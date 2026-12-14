//! Hộp thoại "Chỉnh ảnh trang" viết tay (TASKS_RUST R8.01, R8.05, R8.06; FEATURES L3, L4, L9, L12), port
//! `AdjustDialog.tsx`: làm trắng nền, khử nhiễu, mức đen/trắng và gamma, đường cong 5 điểm, tương phản, độ
//! sáng, đảo màu, thang xám, đổi DPI. "Xem trước" vẽ một trang trước và sau (`pageimg.pagePreview` và
//! `pageimg.enhancePreview`, không đổi tệp). Áp dụng là một `pageimg.enhance` qua `ApplyRevision` cho các
//! trang đã chọn (trống: mọi trang). Không phá hủy theo D117: mỗi lần áp là một bản sửa của phiên, hoàn tác
//! lùi nhiều bước về đúng ảnh gốc; tệp gốc không đổi đến khi lưu.

use std::sync::Arc;

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    RenderImage, Subscription, Window, div, img, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::page_image_tools::{
    AdjustState, CURVE_INPUTS, PageChoice, adjust_apply_params, adjust_preview_params, dpi_valid,
    levels_valid, parse_choice,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_chain, wire,
};
use crate::viewer::Viewer;

/// Ô số của hộp thoại, theo thứ tự trong `numbers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Num {
    WhitenStrength,
    DenoiseStrength,
    Black,
    White,
    Gamma,
    Curve0,
    Curve1,
    Curve2,
    Curve3,
    Curve4,
    Contrast,
    Brightness,
}

pub const NUMS: [Num; 12] = [
    Num::WhitenStrength,
    Num::DenoiseStrength,
    Num::Black,
    Num::White,
    Num::Gamma,
    Num::Curve0,
    Num::Curve1,
    Num::Curve2,
    Num::Curve3,
    Num::Curve4,
    Num::Contrast,
    Num::Brightness,
];

impl Num {
    fn id(self) -> &'static str {
        match self {
            Num::WhitenStrength => "adjust-whiten-strength",
            Num::DenoiseStrength => "adjust-denoise-strength",
            Num::Black => "adjust-black",
            Num::White => "adjust-white",
            Num::Gamma => "adjust-gamma",
            Num::Curve0 => "adjust-curve-0",
            Num::Curve1 => "adjust-curve-1",
            Num::Curve2 => "adjust-curve-2",
            Num::Curve3 => "adjust-curve-3",
            Num::Curve4 => "adjust-curve-4",
            Num::Contrast => "adjust-contrast",
            Num::Brightness => "adjust-brightness",
        }
    }

    /// Khoảng nhận được (như lõi). Mức làm trắng và khử nhiễu gõ theo phần trăm.
    fn range(self) -> (f64, f64) {
        match self {
            Num::WhitenStrength | Num::DenoiseStrength => (0.0, 100.0),
            Num::Black => (0.0, 254.0),
            Num::White => (1.0, 255.0),
            Num::Gamma => (0.11, 10.0),
            Num::Curve0 | Num::Curve1 | Num::Curve2 | Num::Curve3 | Num::Curve4 => (0.0, 255.0),
            Num::Contrast | Num::Brightness => (-100.0, 100.0),
        }
    }

    /// Chữ mặc định của ô (trạng thái "không đổi gì").
    fn default_text(self) -> String {
        let d = AdjustState::default();
        match self {
            Num::WhitenStrength => fmt((d.whiten_strength * 100.0).round()),
            Num::DenoiseStrength => fmt((d.denoise_strength * 100.0).round()),
            Num::Black => d.black.to_string(),
            Num::White => d.white.to_string(),
            Num::Gamma => fmt(d.gamma),
            Num::Curve0 | Num::Curve1 | Num::Curve2 | Num::Curve3 | Num::Curve4 => {
                CURVE_INPUTS[self.curve_index()].to_string()
            }
            Num::Contrast | Num::Brightness => "0".into(),
        }
    }

    fn curve_index(self) -> usize {
        match self {
            Num::Curve1 => 1,
            Num::Curve2 => 2,
            Num::Curve3 => 3,
            Num::Curve4 => 4,
            _ => 0,
        }
    }
}

fn fmt(v: f64) -> String {
    let s = format!("{v}");
    s.replace('.', ",")
}

/// Một số trong khoảng; nhận dấu phẩy thập phân. Ô trống là giá trị mặc định.
pub fn parse_num(num: Num, text: &str) -> Option<f64> {
    let t = text.trim();
    let t = if t.is_empty() {
        num.default_text()
    } else {
        t.to_string()
    };
    let v: f64 = t.replace(',', ".").parse().ok()?;
    let (lo, hi) = num.range();
    (v.is_finite() && v >= lo && v <= hi).then_some(v)
}

/// Các công tắc của hộp thoại.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub whiten: bool,
    pub denoise: bool,
    pub invert: bool,
    pub grayscale: bool,
    pub resize_page: bool,
}

/// Trạng thái từ các ô; `Err(num)` là ô đầu tiên không hợp lệ.
pub fn state_from(texts: &[String], dpi: &str, flags: Flags) -> Result<AdjustState, Num> {
    let get = |num: Num| -> Result<f64, Num> {
        let i = NUMS.iter().position(|n| *n == num).unwrap_or(0);
        parse_num(num, texts.get(i).map(String::as_str).unwrap_or("")).ok_or(num)
    };
    let mut curve = [0.0; 5];
    for (k, num) in [
        Num::Curve0,
        Num::Curve1,
        Num::Curve2,
        Num::Curve3,
        Num::Curve4,
    ]
    .into_iter()
    .enumerate()
    {
        curve[k] = get(num)?;
    }
    Ok(AdjustState {
        whiten: flags.whiten,
        whiten_strength: get(Num::WhitenStrength)? / 100.0,
        denoise: flags.denoise,
        denoise_strength: get(Num::DenoiseStrength)? / 100.0,
        black: get(Num::Black)? as i64,
        white: get(Num::White)? as i64,
        gamma: get(Num::Gamma)?,
        curve,
        contrast: get(Num::Contrast)?,
        brightness: get(Num::Brightness)?,
        invert: flags.invert,
        grayscale: flags.grayscale,
        dpi: dpi.to_string(),
        resize_page: flags.resize_page,
    })
}

/// Trang xem trước (từ 1 trong ô); trống là trang 1.
pub fn preview_page(text: &str, page_count: usize) -> Option<usize> {
    let t = text.trim();
    if t.is_empty() {
        return (page_count > 0).then_some(0);
    }
    let n: usize = t.parse().ok()?;
    (n >= 1 && n <= page_count).then(|| n - 1)
}

/// Ảnh xem trước đã giải (BGRA cho GPUI) và độ sáng trung bình 0..255 (cho a11y và kiểm thử).
pub struct Decoded {
    bgra: image::RgbaImage,
    mean: f64,
}

/// Đọc PNG lõi ghi ra. Gọi trên luồng nền, trước khi phiên tạm (và thư mục xem trước) đóng.
fn decode(path: &str) -> Option<Decoded> {
    let bytes = std::fs::read(path).ok()?;
    let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    let mut sum = 0.0_f64;
    for px in raw.chunks_exact_mut(4) {
        sum += 0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64;
        px.swap(0, 2);
    }
    let mean = sum / (w as f64 * h as f64).max(1.0);
    Some(Decoded {
        bgra: image::RgbaImage::from_raw(w, h, raw)?,
        mean,
    })
}

struct Picture {
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
    mean: f64,
}

impl Picture {
    fn of(decoded: Decoded) -> Self {
        let (width, height) = decoded.bgra.dimensions();
        Self {
            image: Arc::new(RenderImage::new(vec![image::Frame::new(decoded.bgra)])),
            width,
            height,
            mean: decoded.mean,
        }
    }
}

pub struct PageAdjustDialog {
    ctx: ProcessContext,
    pages: Entity<TextInput>,
    preview_page: Entity<TextInput>,
    numbers: Vec<Entity<TextInput>>,
    dpi: Entity<TextInput>,
    flags: Flags,
    before: Option<Picture>,
    after: Option<Picture>,
    error: Option<String>,
    flag_focus: [FocusHandle; 5],
    preview_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for PageAdjustDialog {}

impl ProcessView for PageAdjustDialog {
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

impl PageAdjustDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let pages = cx.new(|cx| TextInput::new(cx, t("pageimg.adjust.pagesPlaceholder")));
        let preview_page = cx.new(|cx| TextInput::new(cx, "1"));
        let current = ctx.target_pages.first().map(|p| (p + 1).to_string());
        if let Some(current) = current {
            preview_page.update(cx, |input, cx| input.set_text(&current, cx));
        }
        let numbers: Vec<Entity<TextInput>> = NUMS
            .iter()
            .map(|num| {
                let text = num.default_text();
                cx.new(|cx| {
                    let mut input = TextInput::new(cx, "");
                    input.set_text(&text, cx);
                    input
                })
            })
            .collect();
        let dpi = cx.new(|cx| TextInput::new(cx, t("pageimg.adjust.dpiPlaceholder")));
        let mut subs = Vec::new();
        for input in numbers.iter().chain([&pages, &preview_page, &dpi]) {
            subs.push(
                cx.subscribe(input, |me: &mut Self, _, event: &TextInputEvent, cx| {
                    if *event == TextInputEvent::Changed {
                        me.form_changed(cx);
                    }
                }),
            );
        }
        Self {
            ctx,
            pages,
            preview_page,
            numbers,
            dpi,
            flags: Flags::default(),
            before: None,
            after: None,
            error: None,
            flag_focus: std::array::from_fn(|_| cx.focus_handle()),
            preview_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn form_changed(&mut self, cx: &mut Context<Self>) {
        self.after = None;
        self.error = None;
        cx.notify();
    }

    fn state(&self, cx: &Context<Self>) -> Result<AdjustState, String> {
        let texts: Vec<String> = self
            .numbers
            .iter()
            .map(|input| input.read(cx).text().to_string())
            .collect();
        let dpi = self.dpi.read(cx).text().to_string();
        let state = state_from(&texts, &dpi, self.flags)
            .map_err(|num| t_with("pageimg.adjust.invalidNumber", &[("field", num.id())]))?;
        if !levels_valid(&state) {
            return Err(t("pageimg.adjust.levelsInvalid"));
        }
        if !dpi_valid(&state) {
            return Err(t("pageimg.adjust.invalidDpi"));
        }
        Ok(state)
    }

    fn apply_params(&self, cx: &Context<Self>) -> Result<serde_json::Value, String> {
        let state = self.state(cx)?;
        let pages = self.pages.read(cx).text().to_string();
        if parse_choice(&pages, self.ctx.page_count) == PageChoice::Invalid {
            return Err(t("pageimg.adjust.invalidPages"));
        }
        adjust_apply_params(&state, &pages, self.ctx.page_count)
            .ok_or_else(|| t("pageimg.adjust.invalidPages"))
    }

    fn run_preview(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = preview_page(self.preview_page.read(cx).text(), self.ctx.page_count)
        else {
            self.error = Some(t("pageimg.adjust.invalidPage"));
            cx.notify();
            return;
        };
        let params = match self.state(cx) {
            Ok(state) => adjust_preview_params(&state, page),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let Some(params) = params else {
            return;
        };
        self.error = None;
        self.before = None;
        self.after = None;
        let ctx = self.ctx.clone();
        // Trước và sau chạy chung một phiên; ảnh được đọc ngay sau mỗi bước, trước khi phiên tạm đóng.
        let steps = vec![
            (
                "pageimg.pagePreview",
                serde_json::json!({ "pageIndex": page }),
            ),
            ("pageimg.enhancePreview", params),
        ];
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            steps,
            |_, ok| ok.data["previewPath"].as_str().and_then(decode),
            |me, outcome, cx| {
                match outcome {
                    Ok(mut shots) => {
                        let after = shots.pop().flatten();
                        let before = shots.pop().flatten();
                        match (before, after) {
                            (Some(before), Some(after)) => {
                                me.before = Some(Picture::of(before));
                                me.after = Some(Picture::of(after));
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

    fn can_run(&self, cx: &Context<Self>) -> bool {
        !self.runner.running && !self.ctx.signed && self.apply_params(cx).is_ok()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        match self.apply_params(cx) {
            Ok(params) => cx.emit(ProcessEvent::ApplyRevision {
                op_id: "pageimg.enhance",
                params,
            }),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    fn flag(
        &self,
        index: usize,
        id: &'static str,
        key: &'static str,
        on: bool,
        set: fn(&mut Flags, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity();
        Checkbox::new(
            id,
            self.flag_focus[index].clone(),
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
                set(&mut me.flags, on);
                me.form_changed(cx);
            });
        })
    }

    fn number(&self, num: Num, label: String) -> impl IntoElement {
        let i = NUMS.iter().position(|n| *n == num).unwrap_or(0);
        div()
            .w(px(96.))
            .child(TextField::new(num.id(), label, self.numbers[i].clone()).dark(self.ctx.dark))
    }
}

fn section(title: String, colors: &Colors) -> impl IntoElement {
    div()
        .text_size(px(chef_theme::shared::TEXT_SM))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgba(colors.text))
        .child(title)
}

impl Render for PageAdjustDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let entity = cx.entity();
        let row = || div().flex().flex_wrap().items_end().gap(px(12.));

        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.))
            .child(
                row().child(
                    div().w(px(220.)).child(
                        TextField::new(
                            "adjust-pages",
                            t("pageimg.adjust.pages"),
                            self.pages.clone(),
                        )
                        .dark(dark),
                    ),
                ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.adjust.pagesHint")),
            )
            .child(section(t("pageimg.adjust.cleanup"), &colors))
            .child(
                row()
                    .child(self.flag(
                        0,
                        "adjust-whiten",
                        "pageimg.adjust.whiten",
                        self.flags.whiten,
                        |f, on| f.whiten = on,
                        cx,
                    ))
                    .child(self.number(
                        Num::WhitenStrength,
                        format!("{} (%)", t("pageimg.adjust.strength")),
                    ))
                    .child(self.flag(
                        1,
                        "adjust-denoise",
                        "pageimg.adjust.denoise",
                        self.flags.denoise,
                        |f, on| f.denoise = on,
                        cx,
                    ))
                    .child(self.number(
                        Num::DenoiseStrength,
                        format!("{} (%)", t("pageimg.adjust.strength")),
                    )),
            )
            .child(section(
                format!(
                    "{} · {}",
                    t("pageimg.adjust.levels"),
                    t("pageimg.adjust.tone")
                ),
                &colors,
            ))
            .child(
                row()
                    .child(self.number(Num::Black, t("pageimg.adjust.black")))
                    .child(self.number(Num::White, t("pageimg.adjust.white")))
                    .child(self.number(Num::Gamma, t("pageimg.adjust.gamma")))
                    .child(self.number(Num::Contrast, t("pageimg.adjust.contrast")))
                    .child(self.number(Num::Brightness, t("pageimg.adjust.brightness"))),
            )
            .child(section(t("pageimg.adjust.curve"), &colors))
            .child(
                row().children(
                    [
                        Num::Curve0,
                        Num::Curve1,
                        Num::Curve2,
                        Num::Curve3,
                        Num::Curve4,
                    ]
                    .into_iter()
                    .map(|num| {
                        let input = CURVE_INPUTS[num.curve_index()].to_string();
                        self.number(
                            num,
                            t_with("pageimg.adjust.curvePoint", &[("input", &input)]),
                        )
                    }),
                ),
            )
            .child(section(t("pageimg.adjust.resolution"), &colors))
            .child(
                row()
                    .child(self.flag(
                        2,
                        "adjust-invert",
                        "pageimg.adjust.invert",
                        self.flags.invert,
                        |f, on| f.invert = on,
                        cx,
                    ))
                    .child(self.flag(
                        3,
                        "adjust-grayscale",
                        "pageimg.adjust.grayscale",
                        self.flags.grayscale,
                        |f, on| f.grayscale = on,
                        cx,
                    ))
                    .child(
                        div().w(px(96.)).child(
                            TextField::new("adjust-dpi", t("pageimg.adjust.dpi"), self.dpi.clone())
                                .dark(dark),
                        ),
                    )
                    .child(self.flag(
                        4,
                        "adjust-resize-page",
                        "pageimg.adjust.resizePage",
                        self.flags.resize_page,
                        |f, on| f.resize_page = on,
                        cx,
                    )),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.adjust.dpiHint")),
            );

        // Cột bên: trang xem trước, nút Xem trước, ảnh trước và sau (luôn nhìn thấy, không cuộn theo cột chính).
        let on_preview = entity.clone();
        let mut side = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                TextField::new(
                    "adjust-preview-page",
                    t("pageimg.adjust.previewPage"),
                    self.preview_page.clone(),
                )
                .dark(dark),
            )
            .child(
                Button::new("adjust-preview", self.preview_focus.clone())
                    .label(t("pageimg.adjust.preview"))
                    .variant(Variant::Secondary)
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running || self.ctx.signed)
                    .on_click(move |_, _, cx| on_preview.update(cx, |me, cx| me.run_preview(cx))),
            );
        if let Some(message) = self.error.clone() {
            a11y::register(Registered {
                id: "adjust-status".into(),
                role: "status",
                name: message.clone(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: None,
                bounds: None,
            });
            side = side.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }
        let shown = [
            ("adjust-before", t("pageimg.adjust.before"), &self.before),
            ("adjust-after", t("pageimg.adjust.after"), &self.after),
        ];
        if self.before.is_some() {
            let mut pair = div().flex().flex_col().gap(px(8.));
            for (id, label, picture) in shown {
                let mut cell = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(small)).child(label.clone()));
                if let Some(p) = picture {
                    a11y::register(Registered {
                        id: id.into(),
                        role: "img",
                        name: label,
                        disabled: false,
                        focused: false,
                        hovered: false,
                        checked: None,
                        value: Some(format!("{}x{} mean {:.1}", p.width, p.height, p.mean)),
                        bounds: None,
                    });
                    let w = 220.0_f32;
                    let h = w * p.height as f32 / p.width.max(1) as f32;
                    cell = cell.child(img(p.image.clone()).w(px(w)).h(px(h)));
                }
                pair = pair.child(cell);
            }
            side = side.child(pair);
        } else {
            side = side.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.adjust.previewEmpty")),
            );
        }

        let mut order = vec![
            self.pages.read(cx).focus_handle(cx),
            self.preview_page.read(cx).focus_handle(cx),
        ];
        order.extend(self.flag_focus.iter().take(2).cloned());
        order.extend(self.numbers.iter().map(|n| n.read(cx).focus_handle(cx)));
        order.extend(self.flag_focus.iter().skip(2).cloned());
        order.push(self.dpi.read(cx).focus_handle(cx));
        order.push(self.preview_focus.clone());
        let dialog = TaskDialog::new("page-adjust-dialog", t("pageimg.adjust.title"), dark)
            .icon("icons/sliders-horizontal.svg")
            .size(Width::Xl)
            .return_focus(self.return_to.clone())
            .description(t("pageimg.adjust.description"))
            .child(main)
            .side_width(250.)
            .preview(side)
            .run_label(t("pageimg.adjust.apply"))
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại chỉnh ảnh trang. Chỉ `Custom::PageAdjust` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::PageAdjust {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| PageAdjustDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        NUMS.iter().map(|n| n.default_text()).collect()
    }

    #[test]
    fn default_fields_change_nothing() {
        let s = state_from(&defaults(), "", Flags::default()).unwrap();
        assert_eq!(s, AdjustState::default());
        let empty: Vec<String> = NUMS.iter().map(|_| String::new()).collect();
        assert_eq!(
            state_from(&empty, "", Flags::default()).unwrap(),
            AdjustState::default()
        );
    }

    #[test]
    fn fields_read_percent_commas_and_flags() {
        let mut texts = defaults();
        texts[0] = "60".into(); // làm trắng 60 %
        texts[2] = "20".into(); // điểm đen
        texts[3] = "230".into();
        texts[4] = "1,5".into(); // gamma
        texts[7] = "150".into(); // đường cong ở 128
        texts[11] = "-15".into(); // độ sáng
        let flags = Flags {
            whiten: true,
            invert: true,
            ..Flags::default()
        };
        let s = state_from(&texts, "300", flags).unwrap();
        assert!(s.whiten && s.invert && !s.denoise);
        assert!((s.whiten_strength - 0.6).abs() < 1e-9);
        assert_eq!((s.black, s.white), (20, 230));
        assert_eq!(s.gamma, 1.5);
        assert_eq!(s.curve[2], 150.0);
        assert_eq!(s.brightness, -15.0);
        assert_eq!(s.dpi, "300");
    }

    #[test]
    fn out_of_range_fields_name_the_field() {
        let mut texts = defaults();
        texts[3] = "256".into();
        assert_eq!(state_from(&texts, "", Flags::default()), Err(Num::White));
        let mut texts = defaults();
        texts[10] = "abc".into();
        assert_eq!(state_from(&texts, "", Flags::default()), Err(Num::Contrast));
        let mut texts = defaults();
        texts[4] = "0,1".into(); // lõi cần gamma > 0,1
        assert_eq!(state_from(&texts, "", Flags::default()), Err(Num::Gamma));
    }

    #[test]
    fn the_preview_page_is_one_based_and_checked() {
        assert_eq!(preview_page("", 3), Some(0));
        assert_eq!(preview_page("3", 3), Some(2));
        assert_eq!(preview_page("4", 3), None);
        assert_eq!(preview_page("0", 3), None);
        assert_eq!(preview_page("x", 3), None);
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in [
                "pageimg.adjust.title",
                "pageimg.adjust.description",
                "pageimg.adjust.pages",
                "pageimg.adjust.pagesHint",
                "pageimg.adjust.previewPage",
                "pageimg.adjust.preview",
                "pageimg.adjust.previewEmpty",
                "pageimg.adjust.before",
                "pageimg.adjust.after",
                "pageimg.adjust.apply",
                "pageimg.adjust.invalidNumber",
                "pageimg.adjust.levelsInvalid",
                "pageimg.adjust.invalidDpi",
                "pageimg.adjust.invalidPages",
                "pageimg.adjust.invalidPage",
                "pageimg.adjust.noPicture",
            ] {
                assert!(catalog.contains_key(key), "{lang:?}: {key}");
            }
        }
    }
}
