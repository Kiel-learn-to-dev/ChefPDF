//! Hộp thoại "Nắn phối cảnh" viết tay (TASKS_RUST R8.03, FEATURES L2): trang chụp xiên thành hình chữ nhật
//! từ bốn góc. "Dò góc" chạy `pageimg.pagePreview` rồi `pageimg.detectQuad` trên một trang: ảnh trang hiện
//! với tứ giác bốn góc dò được (kèm độ tin cậy, khổ giấy đoán được); kéo từng góc bằng chuột để chỉnh.
//! "Xem trước" chạy `pageimg.cropPreview` với đúng bốn góc đó, "Áp dụng" chạy `pageimg.crop` (cùng hàm
//! `_cut` của lõi, nên kết quả là ảnh đã xem). Tứ giác lõm, chéo nhau hay quá nhỏ thì không áp dụng được.
//! Áp dụng là một bản sửa của phiên (D117). Khung chữ nhật tám nắm và kính lúp là R8.18.

use std::cell::Cell;
use std::rc::Rc;

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Render, Subscription, Window,
    canvas, div, img, point, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::crop_geometry::{Point, valid_quad};
use crate::custom_dialogs::{self, Custom};
use crate::page_image_tools::parse_single_page;
use crate::page_preview::{self, Picture};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_chain, wire,
};
use crate::viewer::Viewer;

const SURFACE_MAX_W: f32 = 520.0;
const SURFACE_MAX_H: f32 = 540.0;
/// Bề rộng mỗi ảnh khi có ảnh xem trước đặt cạnh.
const PAIR_W: f32 = 255.0;
/// Bấm trong bán kính này (điểm ảnh màn hình) quanh một góc là kéo góc đó.
const GRAB_RADIUS: f32 = 24.0;
const HANDLE: f32 = 12.0;

/// Bốn góc của cả ảnh: TL, TR, BR, BL.
pub fn full_page() -> [Point; 4] {
    [
        Point { x: 0.0, y: 0.0 },
        Point { x: 1.0, y: 0.0 },
        Point { x: 1.0, y: 1.0 },
        Point { x: 0.0, y: 1.0 },
    ]
}

/// `cornersFraction` của `pageimg.detectQuad` ([[x, y], …] theo TL, TR, BR, BL).
pub fn corners_from_json(v: &Value) -> Option<[Point; 4]> {
    let list = v.as_array()?;
    if list.len() != 4 {
        return None;
    }
    let mut out = full_page();
    for (slot, p) in out.iter_mut().zip(list) {
        *slot = Point {
            x: p[0].as_f64()?.clamp(0.0, 1.0),
            y: p[1].as_f64()?.clamp(0.0, 1.0),
        };
    }
    Some(out)
}

/// Góc gần điểm bấm nhất, nếu trong `radius` điểm ảnh màn hình (ảnh hiện cỡ `w` x `h`).
pub fn nearest_corner(
    corners: &[Point; 4],
    at: (f64, f64),
    w: f32,
    h: f32,
    radius: f32,
) -> Option<usize> {
    corners
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let dx = (c.x - at.0) as f32 * w;
            let dy = (c.y - at.1) as f32 * h;
            (i, (dx * dx + dy * dy).sqrt())
        })
        .filter(|(_, d)| *d <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn corners_json(corners: &[Point; 4]) -> Value {
    let r = |v: f64| (v * 100_000.0).round() / 100_000.0;
    Value::Array(
        corners
            .iter()
            .map(|c| json!({ "x": r(c.x), "y": r(c.y) }))
            .collect(),
    )
}

/// Góc xoay tinh trong ô (độ, ngược chiều kim đồng hồ): trống là 0; ngoài ±15 hay không phải số là None.
pub fn parse_fine_angle(text: &str) -> Option<f64> {
    crate::deskew_dialog::parse_angle(text)
        .ok()
        .map(|a| (a.unwrap_or(0.0) * 100.0).round() / 100.0)
}

fn page_json(page: usize, corners: &[Point; 4], angle: f64) -> Value {
    let mut v = json!({ "pageIndex": page, "corners": corners_json(corners) });
    if angle != 0.0 {
        v["angle"] = json!(angle);
    }
    v
}

/// Tham số `pageimg.crop` cho một trang; `angle` xoay tinh sau khi nắn (như R8.02).
pub fn crop_params(page: usize, corners: &[Point; 4], keep_page_size: bool, angle: f64) -> Value {
    json!({
        "pages": [page_json(page, corners, angle)],
        "keepPageSize": keep_page_size,
    })
}

/// Tham số `pageimg.cropPreview` cho một trang.
pub fn preview_params(page: usize, corners: &[Point; 4], angle: f64) -> Value {
    page_json(page, corners, angle)
}

/// Bốn góc dạng "x,y x,y x,y x,y" (tỉ lệ, 4 chữ số) cho a11y và E2E.
pub fn corners_text(corners: &[Point; 4]) -> String {
    corners
        .iter()
        .map(|c| format!("{:.4},{:.4}", c.x, c.y))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lời báo của kết quả dò góc và có cần xem lại không.
pub fn detect_text(row: &Value) -> (String, bool) {
    if row["status"] != "done" {
        return (t("pageimg.perspective.noSheet"), true);
    }
    let percent = row["confidence"]
        .as_f64()
        .map_or_else(String::new, |c| format!("{:.0}", c * 100.0));
    let paper = row["paperSize"].as_str().unwrap_or("");
    let review = row["needsReview"].as_bool().unwrap_or(true);
    let text = match (review, paper.is_empty()) {
        (true, _) => t_with("pageimg.perspective.review", &[("value", &percent)]),
        (false, true) => t_with("pageimg.perspective.found", &[("value", &percent)]),
        (false, false) => t_with(
            "pageimg.perspective.foundPaper",
            &[("value", &percent), ("paper", paper)],
        ),
    };
    (text, review)
}

pub struct PerspectiveDialog {
    ctx: ProcessContext,
    page: Entity<TextInput>,
    angle: Entity<TextInput>,
    /// Trang đang hiện và ảnh của nó.
    picture: Option<(usize, Picture)>,
    corners: [Point; 4],
    note: Option<(String, bool)>,
    preview: Option<Picture>,
    keep_size: bool,
    dragging: Option<usize>,
    error: Option<String>,
    origin: Rc<Cell<(f32, f32)>>,
    shown: Rc<Cell<(f32, f32)>>,
    focus: [FocusHandle; 4],
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for PerspectiveDialog {}

impl ProcessView for PerspectiveDialog {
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

impl PerspectiveDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let page = cx.new(|cx| TextInput::new(cx, "1"));
        if let Some(current) = ctx.target_pages.first().map(|p| (p + 1).to_string()) {
            page.update(cx, |input, cx| input.set_text(&current, cx));
        }
        let angle = cx.new(|cx| TextInput::new(cx, "0"));
        let subs = vec![
            cx.subscribe(&angle, |me: &mut Self, _, event: &TextInputEvent, cx| {
                if *event == TextInputEvent::Changed {
                    me.error = None;
                    me.preview = None;
                    cx.notify();
                }
            }),
            cx.subscribe(&page, |me: &mut Self, _, event: &TextInputEvent, cx| {
                if *event == TextInputEvent::Changed {
                    // Ảnh, góc và xem trước thuộc trang cũ.
                    me.error = None;
                    me.picture = None;
                    me.note = None;
                    me.preview = None;
                    me.corners = full_page();
                    cx.notify();
                }
            }),
        ];
        Self {
            ctx,
            page,
            angle,
            picture: None,
            corners: full_page(),
            note: None,
            preview: None,
            keep_size: false,
            dragging: None,
            error: None,
            origin: Rc::new(Cell::new((0.0, 0.0))),
            shown: Rc::new(Cell::new((0.0, 0.0))),
            focus: std::array::from_fn(|_| cx.focus_handle()),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn fine_angle(&self, cx: &Context<Self>) -> Option<f64> {
        parse_fine_angle(self.angle.read(cx).text())
    }

    fn page_index(&self, cx: &Context<Self>) -> Option<usize> {
        parse_single_page(self.page.read(cx).text(), self.ctx.page_count)
    }

    fn detect(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = self.page_index(cx) else {
            self.error = Some(t("pageimg.erase.invalidPage"));
            cx.notify();
            return;
        };
        self.error = None;
        self.preview = None;
        self.note = None;
        let ctx = self.ctx.clone();
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            vec![
                ("pageimg.pagePreview", json!({ "pageIndex": page })),
                ("pageimg.detectQuad", json!({ "pages": [page] })),
            ],
            |index, ok| {
                let picture = if index == 0 {
                    ok.data["previewPath"]
                        .as_str()
                        .and_then(page_preview::decode)
                } else {
                    None
                };
                (picture, ok.data["pages"][0].clone())
            },
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut steps) => {
                        let (_, row) = steps.pop().unwrap_or((None, Value::Null));
                        match steps.pop().and_then(|(p, _)| p) {
                            Some(decoded) => {
                                me.picture = Some((page, Picture::of(decoded)));
                                me.corners = corners_from_json(&row["cornersFraction"])
                                    .unwrap_or_else(full_page);
                                me.note = Some(detect_text(&row));
                            }
                            None => me.error = Some(t("pageimg.erase.noPicture")),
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

    fn whole_page(&mut self, cx: &mut Context<Self>) {
        self.corners = full_page();
        self.preview = None;
        cx.notify();
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some((page, _)) = self.picture.as_ref() else {
            return;
        };
        if !valid_quad(&self.corners) {
            self.error = Some(t("pageimg.perspective.invalidQuad"));
            cx.notify();
            return;
        }
        let page = *page;
        let Some(angle) = self.fine_angle(cx) else {
            self.error = Some(t("pageimg.perspective.invalidAngle"));
            cx.notify();
            return;
        };
        self.error = None;
        self.preview = None;
        let params = preview_params(page, &self.corners, angle);
        let ctx = self.ctx.clone();
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            vec![("pageimg.cropPreview", params)],
            |_, ok| ok.data["imagePath"].as_str().and_then(page_preview::decode),
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut steps) => match steps.pop().flatten() {
                        Some(decoded) => me.preview = Some(Picture::of(decoded)),
                        None => me.error = Some(t("pageimg.erase.noPicture")),
                    },
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn can_run(&self, cx: &Context<Self>) -> bool {
        !self.runner.running
            && !self.ctx.signed
            && self.picture.is_some()
            && valid_quad(&self.corners)
            && self.fine_angle(cx).is_some()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run(cx) {
            if self.picture.is_some() && !valid_quad(&self.corners) {
                self.error = Some(t("pageimg.perspective.invalidQuad"));
            } else if self.fine_angle(cx).is_none() {
                self.error = Some(t("pageimg.perspective.invalidAngle"));
            }
            cx.notify();
            return;
        }
        let (Some((page, _)), Some(angle)) = (self.picture.as_ref(), self.fine_angle(cx)) else {
            return;
        };
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "pageimg.crop",
            params: crop_params(*page, &self.corners, self.keep_size, angle),
        });
    }

    /// Điểm chuột (tọa độ cửa sổ) thành tỉ lệ ảnh, kẹp trong 0..1.
    fn fraction(&self, x: f32, y: f32) -> Option<(f64, f64)> {
        let (ox, oy) = self.origin.get();
        let (w, h) = self.shown.get();
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        Some((
            f64::from(((x - ox) / w).clamp(0.0, 1.0)),
            f64::from(((y - oy) / h).clamp(0.0, 1.0)),
        ))
    }

    fn down(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.runner.running || self.picture.is_none() {
            return;
        }
        let Some(at) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) else {
            return;
        };
        let (w, h) = self.shown.get();
        self.dragging = nearest_corner(&self.corners, at, w, h, GRAB_RADIUS);
        cx.notify();
    }

    fn moved(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.dragging else {
            return;
        };
        if let Some(at) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) {
            self.corners[i] = Point { x: at.0, y: at.1 };
            self.preview = None;
            self.error = None;
            cx.notify();
        }
    }

    fn up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.dragging.take() {
            if let Some(at) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) {
                self.corners[i] = Point { x: at.0, y: at.1 };
            }
            if !valid_quad(&self.corners) {
                self.error = Some(t("pageimg.perspective.invalidQuad"));
            }
            cx.notify();
        }
    }

    fn button(
        &self,
        id: &'static str,
        focus: usize,
        label: String,
        disabled: bool,
        act: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Button {
        let entity = cx.entity();
        Button::new(id, self.focus[focus].clone())
            .label(label)
            .variant(Variant::Secondary)
            .size(Size::Sm)
            .dark(self.ctx.dark)
            .disabled(disabled || self.runner.running || self.ctx.signed)
            .on_click(move |_, _, cx| entity.update(cx, act))
    }

    fn surface(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let colors = Colors::of(self.ctx.dark);
        let Some((_, picture)) = self.picture.as_ref() else {
            return div()
                .text_size(px(chef_theme::shared::TEXT_SM))
                .text_color(rgba(colors.muted))
                .child(t("pageimg.perspective.empty"))
                .into_any_element();
        };
        let (pw, ph) = (picture.width.max(1) as f32, picture.height.max(1) as f32);
        let max_w = if self.preview.is_some() {
            PAIR_W
        } else {
            SURFACE_MAX_W
        };
        let scale = (max_w / pw).min(SURFACE_MAX_H / ph);
        let (w, h) = (pw * scale, ph * scale);
        self.shown.set((w, h));
        let valid = valid_quad(&self.corners);
        let quad: Vec<(f32, f32)> = self
            .corners
            .iter()
            .map(|c| (c.x as f32 * w, c.y as f32 * h))
            .collect();
        let edge = if valid { 0x2E9E5BFF } else { 0xE5484DFF };
        let mut stack = div()
            .relative()
            .w(px(w))
            .h(px(h))
            .cursor_crosshair()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_move(cx.listener(Self::moved))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::up))
            .child(
                img(picture.image.clone())
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(w))
                    .h(px(h)),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
                        let mut b = PathBuilder::stroke(px(2.0));
                        b.move_to(point(px(ox + quad[0].0), px(oy + quad[0].1)));
                        for p in quad.iter().skip(1).chain(quad.first()) {
                            b.line_to(point(px(ox + p.0), px(oy + p.1)));
                        }
                        if let Ok(path) = b.build() {
                            window.paint_path(path, rgba(edge));
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        for c in &self.corners {
            stack = stack.child(
                div()
                    .absolute()
                    .left(px(c.x as f32 * w - HANDLE / 2.0))
                    .top(px(c.y as f32 * h - HANDLE / 2.0))
                    .w(px(HANDLE))
                    .h(px(HANDLE))
                    .rounded_full()
                    .bg(rgba(0xFFFFFFFF))
                    .border_2()
                    .border_color(rgba(edge)),
            );
        }
        a11y::register(Registered {
            id: "perspective-surface".into(),
            role: "img",
            name: t("pageimg.perspective.surface"),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(format!(
                "corners {} valid {} size {}x{}",
                corners_text(&self.corners),
                valid,
                picture.width,
                picture.height
            )),
            bounds: None,
        });
        let origin = self.origin.clone();
        div()
            .flex_none()
            .child(stack)
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(b) = bounds.first() {
                    origin.set((b.origin.x.as_f32(), b.origin.y.as_f32()));
                    a11y::set_bounds("perspective-surface", *b);
                }
            })
            .into_any_element()
    }

    /// Ảnh kết quả xem trước (a11y `perspective-after`, giá trị "WxH mean M").
    fn result(&self) -> Option<gpui::AnyElement> {
        let p = self.preview.as_ref()?;
        let label = t("pageimg.adjust.after");
        a11y::register(Registered {
            id: "perspective-after".into(),
            role: "img",
            name: label.clone(),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(format!("{}x{} mean {:.1}", p.width, p.height, p.mean)),
            bounds: None,
        });
        let (pw, ph) = (p.width.max(1) as f32, p.height.max(1) as f32);
        let scale = (PAIR_W / pw).min(SURFACE_MAX_H / ph);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(chef_theme::shared::TEXT_SM))
                        .child(label),
                )
                .child(img(p.image.clone()).w(px(pw * scale)).h(px(ph * scale)))
                .into_any_element(),
        )
    }
}

fn status(id: &'static str, message: String, colour: u32) -> impl IntoElement {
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
        .text_size(px(chef_theme::shared::TEXT_SM))
        .text_color(rgba(colour))
        .child(message)
}

impl Render for PerspectiveDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let no_picture = self.picture.is_none();
        let entity = cx.entity();
        let mut side = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div().w(px(140.)).child(
                    TextField::new(
                        "perspective-page",
                        t("pageimg.dewarp.page"),
                        self.page.clone(),
                    )
                    .dark(dark),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(self.button(
                        "perspective-detect",
                        0,
                        t("pageimg.perspective.detect"),
                        false,
                        Self::detect,
                        cx,
                    ))
                    .child(self.button(
                        "perspective-full",
                        1,
                        t("pageimg.perspective.fullPage"),
                        no_picture,
                        Self::whole_page,
                        cx,
                    ))
                    .child(self.button(
                        "perspective-preview",
                        2,
                        t("pageimg.perspective.preview"),
                        no_picture || !valid_quad(&self.corners),
                        Self::preview,
                        cx,
                    )),
            )
            .child(
                div().w(px(140.)).child(
                    TextField::new(
                        "perspective-angle",
                        t("pageimg.perspective.angle"),
                        self.angle.clone(),
                    )
                    .dark(dark),
                ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.perspective.angleHint")),
            )
            .child(
                Checkbox::new(
                    "perspective-keep-size",
                    self.focus[3].clone(),
                    t("pageimg.perspective.keepSize"),
                    if self.keep_size {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                )
                .dark(dark)
                .on_change(move |state, _, cx| {
                    let on = *state == CheckState::Checked;
                    entity.update(cx, |me, cx| {
                        me.keep_size = on;
                        cx.notify();
                    });
                }),
            );
        if let Some((note, review)) = self.note.clone() {
            side = side.child(status(
                "perspective-note",
                note,
                if review { colors.danger } else { colors.text },
            ));
        }
        if !no_picture {
            side = side.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.perspective.dragHint")),
            );
        }
        if let Some(message) = self.error.clone() {
            side = side.child(status("perspective-status", message, colors.danger));
        }
        let mut main = div().flex().gap(px(10.)).child(self.surface(cx));
        if let Some(result) = self.result() {
            main = main.child(result);
        }
        let order = vec![
            self.page.read(cx).focus_handle(cx),
            self.focus[0].clone(),
            self.focus[1].clone(),
            self.focus[2].clone(),
            self.angle.read(cx).focus_handle(cx),
            self.focus[3].clone(),
        ];
        let dialog = TaskDialog::new("perspective-dialog", t("pageimg.perspective.title"), dark)
            .icon("icons/scan-line.svg")
            .size(Width::Xl)
            .return_focus(self.return_to.clone())
            .description(t("pageimg.perspective.description"))
            .child(main)
            .side_width(280.)
            .preview(side)
            .run_label(t("pageimg.perspective.apply"))
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại nắn phối cảnh. Chỉ `Custom::Perspective` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Perspective {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| PerspectiveDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detected_corners_are_read_in_order_and_clamped() {
        let c =
            corners_from_json(&json!([[0.1, 0.2], [0.9, 0.15], [1.2, 0.95], [0.05, 0.9]])).unwrap();
        assert_eq!(c[0], Point { x: 0.1, y: 0.2 });
        assert_eq!(c[2].x, 1.0);
        assert_eq!(corners_from_json(&json!([[0.1, 0.2]])), None);
        assert_eq!(corners_from_json(&Value::Null), None);
    }

    #[test]
    fn a_press_near_a_corner_grabs_that_corner_only() {
        let c = full_page();
        assert_eq!(
            nearest_corner(&c, (0.02, 0.01), 500.0, 500.0, 24.0),
            Some(0)
        );
        assert_eq!(
            nearest_corner(&c, (0.98, 0.99), 500.0, 500.0, 24.0),
            Some(2)
        );
        assert_eq!(nearest_corner(&c, (0.5, 0.5), 500.0, 500.0, 24.0), None);
    }

    #[test]
    fn crop_and_preview_send_the_same_corners() {
        let c = [
            Point { x: 0.1, y: 0.2 },
            Point { x: 0.9, y: 0.1 },
            Point { x: 0.95, y: 0.9 },
            Point {
                x: 0.123456789,
                y: 0.8,
            },
        ];
        let apply = crop_params(2, &c, true, 0.0);
        let preview = preview_params(2, &c, 0.0);
        assert_eq!(apply["pages"][0]["corners"], preview["corners"]);
        assert_eq!(apply["pages"][0]["pageIndex"], 2);
        assert_eq!(apply["keepPageSize"], true);
        assert_eq!(preview["corners"][3]["x"], 0.12346);
        assert_eq!(
            corners_text(&full_page()),
            "0.0000,0.0000 1.0000,0.0000 1.0000,1.0000 0.0000,1.0000"
        );
    }

    #[test]
    fn the_fine_angle_goes_to_crop_and_preview_alike() {
        let c = full_page();
        assert_eq!(parse_fine_angle(""), Some(0.0));
        assert_eq!(parse_fine_angle("-1,25"), Some(-1.25));
        assert_eq!(parse_fine_angle("16"), None);
        assert_eq!(parse_fine_angle("x"), None);
        let apply = crop_params(0, &c, false, 1.5);
        assert_eq!(apply["pages"][0]["angle"], 1.5);
        assert_eq!(preview_params(0, &c, 1.5)["angle"], 1.5);
        assert!(
            crop_params(0, &c, false, 0.0)["pages"][0]
                .get("angle")
                .is_none()
        );
    }

    #[test]
    fn crossed_corners_are_not_a_quad() {
        let mut c = full_page();
        assert!(valid_quad(&c));
        c.swap(1, 2);
        assert!(!valid_quad(&c));
    }

    #[test]
    fn detect_results_are_told_in_words() {
        let (found, review) = detect_text(&json!({
            "status": "done", "confidence": 0.9, "needsReview": false, "paperSize": "A4"
        }));
        assert!(
            !review && found.contains("A4") && found.contains("90"),
            "{found}"
        );
        let (low, review) =
            detect_text(&json!({ "status": "done", "confidence": 0.3, "needsReview": true }));
        assert!(review && low.contains("30"), "{low}");
        let (none, review) = detect_text(&json!({ "status": "skipped", "reason": "NO_IMAGE" }));
        assert!(review && !none.starts_with("pageimg."), "{none}");
    }
}
