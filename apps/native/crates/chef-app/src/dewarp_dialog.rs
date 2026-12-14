//! Hộp thoại "Làm phẳng trang cong" viết tay (TASKS_RUST R8.13, R8.14; FEATURES L13), thay hộp thoại sinh
//! từ schema của `pageimg.dewarp`.
//!
//! "Dò dòng chữ" chạy `pageimg.pagePreview` rồi `pageimg.dewarpDetect` trên một trang: ảnh trang hiện cùng
//! các dòng chữ dò được (xanh) và lưới làm phẳng (đường đỏ ở giữa trang, đi theo độ cong của chữ). Trang
//! không đủ dòng chữ dài thì có lời báo vì sao không làm được. Lưới được giữ trong hộp thoại và gửi nguyên
//! cho `pageimg.dewarp` (`grid`) khi áp dụng cho trang đã dò, nên kết quả là lưới đã xem. Chưa dò thì áp
//! dụng tự dò từng trang trong phạm vi. "Xem trước" chạy `pageimg.dewarpPreview` với cùng lưới (hoặc tự dò)
//! và đặt ảnh kết quả cạnh ảnh gốc. Áp dụng là một bản sửa của phiên (D117).
//!
//! Kéo lưới (R8.14): bấm gần đường đỏ rồi kéo lên hoặc xuống thì lưới uốn quanh điểm đó, giảm dần theo hình
//! chuông ra hai bên (`bend`). Lưới đã chỉnh tay được áp dụng cả khi độ tin cậy dò thấp: người dùng đã xem.

use std::cell::Cell;
use std::rc::Rc;

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Render, Subscription, Window,
    canvas, div, img, point, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::page_image_tools::{PageChoice, parse_choice, parse_single_page};
use crate::page_preview::{self, Picture};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_chain, wire,
};
use crate::viewer::Viewer;

const SURFACE_MAX_W: f32 = 520.0;
const SURFACE_MAX_H: f32 = 540.0;
/// Bề rộng mỗi ảnh khi có ảnh xem trước đặt cạnh.
const PAIR_W: f32 = 255.0;
/// Bấm cách đường đỏ trong chừng này điểm ảnh màn hình là kéo lưới.
const GRAB_PX: f32 = 14.0;
/// Bán kính (tỉ lệ bề rộng) của hình chuông khi uốn lưới.
pub const BEND_RADIUS: f64 = 0.12;
/// Giới hạn dịch của lõi (tỉ lệ chiều cao).
pub const MAX_SHIFT: f64 = 0.25;

/// Lưới làm phẳng như lõi báo (`grid` của `pageimg.dewarpDetect`): `x` tỉ lệ bề rộng tăng dần, `shift`
/// tỉ lệ chiều cao (dương: chữ ở đó thấp hơn và được kéo lên).
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub x: Vec<f64>,
    pub shift: Vec<f64>,
}

impl Grid {
    pub fn from_json(v: &Value) -> Option<Self> {
        let nums = |key: &str| -> Option<Vec<f64>> {
            v[key].as_array()?.iter().map(Value::as_f64).collect()
        };
        let (x, shift) = (nums("x")?, nums("shift")?);
        (x.len() >= 2 && x.len() == shift.len() && x.windows(2).all(|p| p[1] > p[0]))
            .then_some(Self { x, shift })
    }

    pub fn to_json(&self) -> Value {
        let r = |v: &f64| (v * 100_000.0).round() / 100_000.0;
        json!({ "x": self.x.iter().map(r).collect::<Vec<_>>(), "shift": self.shift.iter().map(r).collect::<Vec<_>>() })
    }

    /// Biên độ (nửa khoảng từ thấp nhất đến cao nhất) theo điểm ảnh của ảnh cao `height`.
    pub fn amplitude_px(&self, height: f64) -> f64 {
        let (lo, hi) = self
            .shift
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        (hi - lo) / 2.0 * height
    }
}

impl Grid {
    /// Độ dịch tại `x` (nội suy thẳng, ngoài hai đầu giữ giá trị đầu).
    pub fn at(&self, x: f64) -> f64 {
        let (xs, ys) = (&self.x, &self.shift);
        if x <= xs[0] {
            return ys[0];
        }
        for i in 1..xs.len() {
            if x <= xs[i] {
                let t = (x - xs[i - 1]) / (xs[i] - xs[i - 1]);
                return ys[i - 1] + t * (ys[i] - ys[i - 1]);
            }
        }
        ys[ys.len() - 1]
    }
}

/// Uốn lưới: cộng `dy` (tỉ lệ chiều cao) tại `x0`, giảm theo hình chuông bán kính [`BEND_RADIUS`] ra hai bên,
/// kẹp trong ±[`MAX_SHIFT`].
pub fn bend(base: &[f64], xs: &[f64], x0: f64, dy: f64) -> Vec<f64> {
    base.iter()
        .zip(xs)
        .map(|(s, x)| {
            let k = ((x - x0) / BEND_RADIUS).powi(2);
            (s + dy * (-k).exp()).clamp(-MAX_SHIFT, MAX_SHIFT)
        })
        .collect()
}

/// Các dòng chữ dò được: mỗi dòng là các điểm (x, y) tỉ lệ ảnh.
pub fn lines_from_json(v: &Value) -> Vec<Vec<(f64, f64)>> {
    v.as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| {
                    line.as_array()?
                        .iter()
                        .map(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
                        .collect::<Option<Vec<_>>>()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Lời báo của kết quả dò (`status`, `reason`, `confidence`, `correctionPx`, `lines`).
pub fn detect_text(row: &Value) -> String {
    let lines = row["lines"].as_array().map_or(0, Vec::len).to_string();
    let percent = row["confidence"]
        .as_f64()
        .map_or_else(String::new, |c| format!("{:.0}", c * 100.0));
    let px = row["correctionPx"]
        .as_f64()
        .map_or_else(String::new, |c| format!("{c:.1}").replace('.', ","));
    match (row["status"].as_str(), row["reason"].as_str()) {
        (Some("done"), _) => t_with(
            "pageimg.dewarp.found",
            &[("lines", &lines), ("value", &percent), ("px", &px)],
        ),
        (_, Some("LOW_CONFIDENCE")) => t_with(
            "pageimg.dewarp.lowConfidence",
            &[("lines", &lines), ("value", &percent)],
        ),
        (_, Some("NO_TEXT")) => t("pageimg.dewarp.noText"),
        (_, Some("FEW_LINES")) => t_with("pageimg.dewarp.fewLines", &[("lines", &lines)]),
        (_, Some("FLAT")) => t("pageimg.dewarp.flat"),
        (_, Some("TOO_CURVED")) => t("pageimg.dewarp.tooCurved"),
        _ => t("pageimg.adjust.noPicture"),
    }
}

/// Tham số `pageimg.dewarpPreview` cho trang `page`: cùng lưới sẽ áp dụng, hoặc tự dò.
pub fn preview_params(page: usize, grid: Option<&Grid>) -> Value {
    let mut v = json!({ "pages": [page] });
    if let Some(grid) = grid {
        v["grid"] = grid.to_json();
    }
    v
}

/// Tham số `pageimg.dewarp`: có lưới thì áp lưới cho trang đã dò; không thì tự dò các trang chọn.
pub fn apply_params(grid: Option<(usize, &Grid)>, pages: &str, page_count: usize) -> Option<Value> {
    if let Some((page, grid)) = grid {
        return Some(json!({ "pages": [page], "grid": grid.to_json() }));
    }
    let mut v = json!({});
    match parse_choice(pages, page_count) {
        PageChoice::Invalid => return None,
        PageChoice::Pages(p) => v["pages"] = json!(p),
        PageChoice::All => {}
    }
    Some(v)
}

/// Kết quả dò đang giữ: trang, ảnh, các dòng, lưới (nếu dùng được), lời báo.
struct Detection {
    page: usize,
    picture: Picture,
    lines: Vec<Vec<(f64, f64)>>,
    grid: Option<Grid>,
    note: String,
    usable: bool,
    /// Lưới đã kéo tay.
    edited: bool,
}

/// Đang kéo lưới: điểm bấm (tỉ lệ) và lưới lúc bấm.
struct Drag {
    x0: f64,
    y0: f64,
    base: Vec<f64>,
}

pub struct DewarpDialog {
    ctx: ProcessContext,
    page: Entity<TextInput>,
    pages: Entity<TextInput>,
    detection: Option<Detection>,
    /// Ảnh kết quả xem trước và trang của nó.
    preview: Option<(usize, Picture)>,
    error: Option<String>,
    drag: Option<Drag>,
    origin: Rc<Cell<(f32, f32)>>,
    shown: Rc<Cell<(f32, f32)>>,
    focus: [FocusHandle; 3],
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for DewarpDialog {}

impl ProcessView for DewarpDialog {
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

impl DewarpDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let page = cx.new(|cx| TextInput::new(cx, "1"));
        if let Some(current) = ctx.target_pages.first().map(|p| (p + 1).to_string()) {
            page.update(cx, |input, cx| input.set_text(&current, cx));
        }
        let pages = cx.new(|cx| TextInput::new(cx, t("pageimg.adjust.pagesPlaceholder")));
        let mut subs = Vec::new();
        subs.push(
            cx.subscribe(&page, |me: &mut Self, _, event: &TextInputEvent, cx| {
                if *event == TextInputEvent::Changed {
                    // Kết quả dò và xem trước thuộc trang cũ.
                    me.error = None;
                    me.detection = None;
                    me.preview = None;
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&pages, |me: &mut Self, _, event: &TextInputEvent, cx| {
                if *event == TextInputEvent::Changed {
                    me.error = None;
                    cx.notify();
                }
            }),
        );
        Self {
            ctx,
            page,
            pages,
            detection: None,
            preview: None,
            error: None,
            drag: None,
            origin: Rc::new(Cell::new((0.0, 0.0))),
            shown: Rc::new(Cell::new((0.0, 0.0))),
            focus: std::array::from_fn(|_| cx.focus_handle()),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn detect(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = parse_single_page(self.page.read(cx).text(), self.ctx.page_count) else {
            self.error = Some(t("pageimg.erase.invalidPage"));
            cx.notify();
            return;
        };
        self.error = None;
        self.detection = None;
        self.preview = None;
        let ctx = self.ctx.clone();
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            vec![
                ("pageimg.pagePreview", json!({ "pageIndex": page })),
                ("pageimg.dewarpDetect", json!({ "pageIndex": page })),
            ],
            |index, ok| {
                let picture = if index == 0 {
                    ok.data["previewPath"]
                        .as_str()
                        .and_then(page_preview::decode)
                } else {
                    None
                };
                (picture, ok.data.clone())
            },
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut steps) => {
                        let (_, row) = steps.pop().unwrap_or((None, Value::Null));
                        let (picture, _) = steps.pop().unwrap_or((None, Value::Null));
                        match picture {
                            Some(decoded) => {
                                let grid = Grid::from_json(&row["grid"]);
                                me.detection = Some(Detection {
                                    page,
                                    picture: Picture::of(decoded),
                                    lines: lines_from_json(&row["lines"]),
                                    usable: grid.is_some() && row["status"] == "done",
                                    grid,
                                    note: detect_text(&row),
                                    edited: false,
                                });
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

    fn forget(&mut self, cx: &mut Context<Self>) {
        self.detection = None;
        self.preview = None;
        cx.notify();
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = parse_single_page(self.page.read(cx).text(), self.ctx.page_count) else {
            self.error = Some(t("pageimg.erase.invalidPage"));
            cx.notify();
            return;
        };
        self.error = None;
        self.preview = None;
        let grid = self.grid().filter(|(p, _)| *p == page).map(|(_, g)| g);
        let ctx = self.ctx.clone();
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            vec![("pageimg.dewarpPreview", preview_params(page, grid))],
            |_, ok| {
                ok.data["pages"][0]["resultPath"]
                    .as_str()
                    .and_then(page_preview::decode)
            },
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut steps) => match steps.pop() {
                        Some(Some(decoded)) => {
                            me.preview = Some((page, Picture::of(decoded)));
                        }
                        // Trang không có ảnh quét (lõi bỏ qua) hoặc ảnh không đọc được.
                        _ => me.error = Some(t("pageimg.erase.noPicture")),
                    },
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Lưới dùng khi áp dụng: chỉ khi trang dò dùng được.
    fn grid(&self) -> Option<(usize, &Grid)> {
        let d = self.detection.as_ref()?;
        if !d.usable && !d.edited {
            return None;
        }
        d.grid.as_ref().map(|g| (d.page, g))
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

    fn down(&mut self, ev: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let Some((fx, fy)) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) else {
            return;
        };
        let (_, h) = self.shown.get();
        let Some(grid) = self.detection.as_ref().and_then(|d| d.grid.as_ref()) else {
            return;
        };
        // Đường đỏ vẽ ở 0,5 + shift của chiều cao.
        if ((0.5 + grid.at(fx) - fy) as f32 * h).abs() <= GRAB_PX {
            self.drag = Some(Drag {
                x0: fx,
                y0: fy,
                base: grid.shift.clone(),
            });
        }
    }

    fn moved(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((_, fy)) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) else {
            return;
        };
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        if let Some(d) = self.detection.as_mut()
            && let Some(grid) = d.grid.as_mut()
        {
            grid.shift = bend(&drag.base, &grid.x, drag.x0, fy - drag.y0);
            d.edited = true;
            self.preview = None;
            cx.notify();
        }
    }

    fn up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        // Lần di cuối cùng đặt đúng chỗ nhả chuột.
        self.moved(
            &MouseMoveEvent {
                position: ev.position,
                pressed_button: Some(MouseButton::Left),
                modifiers: ev.modifiers,
            },
            window,
            cx,
        );
        self.drag = None;
        cx.notify();
    }

    fn params(&self, cx: &Context<Self>) -> Option<Value> {
        if self
            .detection
            .as_ref()
            .is_some_and(|d| !d.usable && !d.edited)
        {
            // Trang đã dò mà không làm được: không áp dụng tự dò thay, để người dùng thấy lý do.
            return None;
        }
        apply_params(self.grid(), self.pages.read(cx).text(), self.ctx.page_count)
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        match self.params(cx) {
            Some(params) => cx.emit(ProcessEvent::ApplyRevision {
                op_id: "pageimg.dewarp",
                params,
            }),
            None => {
                // Trang đã dò mà không làm được thì lời báo dò đã nói lý do; còn lại là khoảng trang sai.
                if self.detection.as_ref().is_none_or(|d| d.usable || d.edited) {
                    self.error = Some(t("pageimg.dewarp.invalidPages"));
                }
                cx.notify();
            }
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
        let Some(d) = self.detection.as_ref() else {
            return div()
                .text_size(px(chef_theme::shared::TEXT_SM))
                .text_color(rgba(colors.muted))
                .child(t("pageimg.dewarp.detectEmpty"))
                .into_any_element();
        };
        let picture = &d.picture;
        let (pw, ph) = (picture.width.max(1) as f32, picture.height.max(1) as f32);
        let max_w = if self.preview.is_some() {
            PAIR_W
        } else {
            SURFACE_MAX_W
        };
        let scale = (max_w / pw).min(SURFACE_MAX_H / ph);
        let (w, h) = (pw * scale, ph * scale);
        self.shown.set((w, h));
        let lines: Vec<Vec<(f32, f32)>> = d
            .lines
            .iter()
            .map(|l| l.iter().map(|p| (p.0 as f32 * w, p.1 as f32 * h)).collect())
            .collect();
        let curve: Vec<(f32, f32)> = d
            .grid
            .as_ref()
            .map(|g| {
                g.x.iter()
                    .zip(&g.shift)
                    .map(|(x, s)| (*x as f32 * w, (0.5 + *s as f32) * h))
                    .collect()
            })
            .unwrap_or_default();
        a11y::register(Registered {
            id: "dewarp-surface".into(),
            role: "img",
            name: t("pageimg.dewarp.original"),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(format!(
                "lines {} grid {} amp {:.1} size {}x{} edited {} mid {:.4}",
                d.lines.len(),
                d.grid.as_ref().map_or(0, |g| g.x.len()),
                d.grid
                    .as_ref()
                    .map_or(0.0, |g| g.amplitude_px(f64::from(picture.height))),
                picture.width,
                picture.height,
                d.edited,
                // Where the red line crosses the middle of the page (fraction of the height).
                d.grid.as_ref().map_or(0.5, |g| 0.5 + g.at(0.5))
            )),
            bounds: None,
        });
        let origin = self.origin.clone();
        div()
            .flex_none()
            .child(
                div()
                    .relative()
                    .w(px(w))
                    .h(px(h))
                    .cursor_row_resize()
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
                                let mut draw = |points: &[(f32, f32)], width: f32, colour: u32| {
                                    let mut b = PathBuilder::stroke(px(width));
                                    let mut it = points.iter();
                                    let Some(first) = it.next() else { return };
                                    b.move_to(point(px(ox + first.0), px(oy + first.1)));
                                    for p in it {
                                        b.line_to(point(px(ox + p.0), px(oy + p.1)));
                                    }
                                    if let Ok(path) = b.build() {
                                        window.paint_path(path, rgba(colour));
                                    }
                                };
                                for line in &lines {
                                    draw(line, 2.0, 0x2E9E5BCC);
                                }
                                draw(&curve, 2.5, 0xE5484DFF);
                            },
                        )
                        .absolute()
                        .size_full(),
                    ),
            )
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(b) = bounds.first() {
                    origin.set((b.origin.x.as_f32(), b.origin.y.as_f32()));
                    a11y::set_bounds("dewarp-surface", *b);
                }
            })
            .into_any_element()
    }

    /// Ảnh kết quả xem trước (a11y `dewarp-after`, giá trị "WxH mean M"), hoặc không có gì.
    fn result(&self) -> Option<gpui::AnyElement> {
        let (_, p) = self.preview.as_ref()?;
        let label = t("pageimg.dewarp.result");
        a11y::register(Registered {
            id: "dewarp-after".into(),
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

impl Render for DewarpDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let mut side = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div().w(px(140.)).child(
                    TextField::new("dewarp-page", t("pageimg.dewarp.page"), self.page.clone())
                        .dark(dark),
                ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(self.button(
                        "dewarp-detect",
                        0,
                        t("pageimg.dewarp.detect"),
                        false,
                        Self::detect,
                        cx,
                    ))
                    .child(
                        self.button(
                            "dewarp-preview",
                            1,
                            t("pageimg.dewarp.preview"),
                            self.detection
                                .as_ref()
                                .is_some_and(|d| !d.usable && !d.edited),
                            Self::preview,
                            cx,
                        ),
                    )
                    .child(self.button(
                        "dewarp-forget",
                        2,
                        t("pageimg.dewarp.forget"),
                        self.detection.is_none(),
                        Self::forget,
                        cx,
                    )),
            );
        if let Some(d) = self.detection.as_ref() {
            side = side.child(status(
                "dewarp-note",
                d.note.clone(),
                if d.usable { colors.text } else { colors.danger },
            ));
            if d.edited {
                side = side.child(status(
                    "dewarp-edited",
                    t("pageimg.dewarp.edited"),
                    colors.text,
                ));
            }
        }
        if self.grid().is_some() {
            side = side.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("pageimg.dewarp.gridHint")),
            );
        } else {
            side = side
                .child(
                    TextField::new(
                        "dewarp-pages",
                        t("pageimg.dewarp.pages"),
                        self.pages.clone(),
                    )
                    .dark(dark),
                )
                .child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("pageimg.dewarp.autoHint")),
                );
        }
        if let Some(message) = self.error.clone() {
            side = side.child(status("dewarp-status", message, colors.danger));
        }
        let mut main = div().flex().gap(px(10.)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .when(self.preview.is_some(), |d| {
                    d.child(
                        div()
                            .text_size(px(small))
                            .child(t("pageimg.dewarp.original")),
                    )
                })
                .child(self.surface(cx)),
        );
        if let Some(result) = self.result() {
            main = main.child(result);
        }
        let order = vec![
            self.page.read(cx).focus_handle(cx),
            self.focus[0].clone(),
            self.focus[1].clone(),
            self.focus[2].clone(),
            self.pages.read(cx).focus_handle(cx),
        ];
        let can_run = !self.runner.running && !self.ctx.signed && self.params(cx).is_some();
        let dialog = TaskDialog::new("dewarp-dialog", t("pageimg.dewarp.title"), dark)
            .icon("icons/stretch-vertical.svg")
            .size(Width::Xl)
            .return_focus(self.return_to.clone())
            .description(t("pageimg.dewarp.descriptionGrid"))
            .child(main)
            .side_width(280.)
            .preview(side)
            .run_label(t("pageimg.dewarp.apply"))
            .can_run(can_run)
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại làm phẳng trang cong. Chỉ `Custom::Dewarp` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Dewarp {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| DewarpDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_parse_only_when_increasing_and_paired() {
        let g = Grid::from_json(&json!({ "x": [0.0, 0.5, 1.0], "shift": [0.02, -0.01, 0.02] }))
            .unwrap();
        assert_eq!(g.x.len(), 3);
        assert!((g.amplitude_px(1000.0) - 15.0).abs() < 1e-9);
        assert_eq!(g.to_json()["shift"][1], -0.01);
        assert_eq!(
            Grid::from_json(&json!({ "x": [0.5, 0.2], "shift": [0, 0] })),
            None
        );
        assert_eq!(
            Grid::from_json(&json!({ "x": [0.1, 0.2], "shift": [0] })),
            None
        );
        assert_eq!(Grid::from_json(&Value::Null), None);
    }

    #[test]
    fn lines_are_read_as_point_lists() {
        let lines = lines_from_json(&json!([[[0.1, 0.2], [0.3, 0.25]], [[0.1, 0.4]]]));
        assert_eq!(lines, vec![vec![(0.1, 0.2), (0.3, 0.25)], vec![(0.1, 0.4)]]);
        assert!(lines_from_json(&Value::Null).is_empty());
    }

    #[test]
    fn apply_sends_the_grid_for_the_detected_page_or_detects_each_page() {
        let g = Grid {
            x: vec![0.0, 1.0],
            shift: vec![0.01, -0.01],
        };
        let v = apply_params(Some((2, &g)), "1-3", 5).unwrap();
        assert_eq!(v["pages"], json!([2]));
        assert_eq!(v["grid"]["x"], json!([0.0, 1.0]));
        assert_eq!(apply_params(None, "", 5), Some(json!({})));
        assert_eq!(
            apply_params(None, "2-3", 5),
            Some(json!({ "pages": [1, 2] }))
        );
        assert_eq!(apply_params(None, "9", 5), None);
    }

    #[test]
    fn bending_moves_the_grabbed_point_most_and_fades_out() {
        let xs: Vec<f64> = (0..=10).map(|i| f64::from(i) / 10.0).collect();
        let base = vec![0.0; 11];
        let bent = bend(&base, &xs, 0.5, 0.02);
        assert!((bent[5] - 0.02).abs() < 1e-12);
        // 0,1 away the bell is exp(-(0.1/0.12)^2), about half.
        assert!((bent[4] - 0.02 * 0.4994).abs() < 1e-4 && (bent[4] - bent[6]).abs() < 1e-12);
        assert!(bent[0].abs() < 0.02 * 1e-6, "{}", bent[0]);
        assert_eq!(bend(&base, &xs, 0.5, 1.0)[5], MAX_SHIFT);
        let g = Grid {
            x: vec![0.0, 0.5, 1.0],
            shift: vec![0.0, 0.02, -0.02],
        };
        assert!((g.at(0.25) - 0.01).abs() < 1e-12);
        assert_eq!(g.at(-1.0), 0.0);
        assert_eq!(g.at(2.0), -0.02);
    }

    #[test]
    fn the_preview_uses_the_grid_that_will_be_applied() {
        let g = Grid {
            x: vec![0.0, 1.0],
            shift: vec![0.01, -0.01],
        };
        assert_eq!(preview_params(1, None), json!({ "pages": [1] }));
        assert_eq!(preview_params(1, Some(&g))["grid"], g.to_json());
    }

    #[test]
    fn every_detect_outcome_is_told_in_words() {
        for (status, reason) in [
            ("done", ""),
            ("review", "LOW_CONFIDENCE"),
            ("skipped", "NO_TEXT"),
            ("skipped", "FEW_LINES"),
            ("skipped", "FLAT"),
            ("skipped", "TOO_CURVED"),
        ] {
            let text = detect_text(&json!({
                "status": status, "reason": reason, "confidence": 0.8, "correctionPx": 12.5,
                "lines": [[[0.1, 0.1]], [[0.1, 0.2]]],
            }));
            assert!(
                !text.is_empty() && !text.starts_with("pageimg."),
                "{status} {reason}: {text}"
            );
        }
        let few =
            detect_text(&json!({ "status": "skipped", "reason": "FEW_LINES", "lines": [[], []] }));
        assert!(few.contains('2'), "{few}");
    }
}
