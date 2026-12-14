//! Hộp thoại "Tẩy vùng và xóa vết màu" viết tay (TASKS_RUST R8.10, R8.11; FEATURES L10, L11), port
//! `EraseDialog.tsx` và thêm cọ tự do, màu tô tự chọn và ống hút màu.
//!
//! - **Tẩy vùng** (`pageimg.erase`): xem trước một trang, kéo khung chữ nhật hoặc vẽ bằng cọ. Khung gửi
//!   dạng `rects` (tỉ lệ ảnh); nét cọ được vẽ thành mặt nạ PNG (trắng là tẩy) ở độ phân giải ảnh xem trước,
//!   lõi co mặt nạ theo ảnh thật. Tô bằng màu giấy tự dò (lõi thêm hạt giấy) hoặc một màu `#rrggbb`.
//! - **Xóa vết màu** (`pageimg.removeStains`): một trong ba loại mực có sẵn, hoặc màu hút từ ảnh trang
//!   (bấm vào ảnh): dải sắc độ ±15° quanh màu đã hút. Màu gần xám (chữ đen, nền giấy) bị từ chối vì lõi chỉ
//!   xóa điểm có độ bão hòa từ 0,4.
//!
//! Áp dụng là một bản sửa của phiên (D117), hoàn tác được.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, Size, Variant};
use chef_ui::choice::{RadioGroup, RadioItem};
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

use crate::custom_dialogs::{self, Custom};
use crate::page_image_tools::{
    EraseRect, FINGER_BRUSH_DEFAULT, FINGER_BRUSH_MAX, FINGER_BRUSH_MIN, FingerMask, PageChoice,
    STAIN_PRESETS, StainPreset, brush_radius_px, parse_choice, parse_single_page, rect_from_drag,
};
use crate::page_preview::{self, Picture};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_chain, wire,
};
use crate::viewer::Viewer;

/// Nửa bề rộng dải sắc độ quanh màu đã hút (độ).
pub const PICK_SPAN: f64 = 15.0;
/// Độ bão hòa nhỏ nhất lõi xóa (`minSaturation` mặc định).
pub const MIN_SATURATION: f64 = 0.4;
/// Khung vẽ ảnh lớn nhất trong hộp thoại (điểm logic).
const SURFACE_MAX_W: f32 = 520.0;
const SURFACE_MAX_H: f32 = 540.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Erase,
    Stain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Rect,
    Brush,
}

/// Sắc độ (độ, 0..360) và độ bão hòa HSV (0..1) của một màu RGB.
pub fn hue_saturation(rgb: [u8; 3]) -> (f64, f64) {
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let saturation = if max <= 0.0 { 0.0 } else { delta / max };
    if delta <= f64::EPSILON {
        return (0.0, saturation);
    }
    let hue = if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue.rem_euclid(360.0), saturation)
}

/// Dải sắc độ quanh màu đã hút; vòng qua 0 khi cần (hueMin > hueMax như lõi). None khi màu gần xám.
pub fn picked_preset(rgb: [u8; 3]) -> Option<StainPreset> {
    let (hue, saturation) = hue_saturation(rgb);
    if saturation < MIN_SATURATION {
        return None;
    }
    let lo = (hue - PICK_SPAN).rem_euclid(360.0).round() as u32 % 360;
    let hi = (hue + PICK_SPAN).rem_euclid(360.0).round() as u32 % 360;
    Some(StainPreset {
        id: "picked",
        hue_min: lo,
        hue_max: hi,
    })
}

/// `#rrggbb` hợp lệ cho lõi (`FillPattern`).
pub fn valid_colour(text: &str) -> bool {
    let t = text.trim();
    t.len() == 7 && t.starts_with('#') && t[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Một nét cọ: bán kính theo phần nghìn bề rộng trang, các điểm theo tỉ lệ ảnh.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub size: f64,
    pub points: Vec<(f64, f64)>,
}

/// Vẽ các nét cọ thành mặt nạ `width`x`height` (255 là tẩy).
pub fn rasterize(strokes: &[Stroke], width: usize, height: usize) -> FingerMask {
    let mut mask = FingerMask::new(width, height);
    for stroke in strokes {
        let radius = brush_radius_px(stroke.size, width) as f64;
        let at = |p: (f64, f64)| (p.0 * width as f64, p.1 * height as f64);
        match stroke.points.as_slice() {
            [] => {}
            [only] => {
                let (x, y) = at(*only);
                mask.stamp_disc(x, y, radius, 255);
            }
            points => {
                for pair in points.windows(2) {
                    mask.stroke_line(at(pair[0]), at(pair[1]), radius, 255);
                }
            }
        }
    }
    mask
}

/// Tham số `pageimg.erase`. Cần ít nhất một khung hoặc một mặt nạ.
pub fn erase_apply_params(
    page: usize,
    rects: &[EraseRect],
    mask_path: Option<&str>,
    fill: &str,
) -> Option<Value> {
    if rects.is_empty() && mask_path.is_none() {
        return None;
    }
    let round4 = |v: f64| (v * 10_000.0).round() / 10_000.0;
    let mut v = json!({ "pageIndex": page, "fill": fill });
    if !rects.is_empty() {
        v["rects"] = json!(
            rects
                .iter()
                .map(|r| json!({"x": round4(r.x), "y": round4(r.y), "w": round4(r.w), "h": round4(r.h)}))
                .collect::<Vec<_>>()
        );
    }
    if let Some(path) = mask_path {
        v["maskPath"] = json!(path);
    }
    Some(v)
}

/// Ngưỡng tối `minValue` (D118): bút dạ quang 0,3 để chữ đen dưới nó còn; màu hút từ trang nửa độ sáng
/// của màu đó; bút xanh và dấu đỏ 0 vì nét đậm của chúng (xanh than, V khoảng 0,28) vẫn là mực.
pub fn stain_min_value(preset: StainPreset, picked: Option<[u8; 3]>) -> f64 {
    match (preset.id, picked) {
        ("highlighter", _) => 0.3,
        ("picked", Some(rgb)) => {
            let value = f64::from(rgb.into_iter().max().unwrap_or(0)) / 255.0;
            (value / 2.0 * 100.0).round() / 100.0
        }
        _ => 0.0,
    }
}

/// Tham số `pageimg.removeStains`: trang trống là mọi trang.
pub fn stain_apply_params(
    pages: &str,
    page_count: usize,
    preset: StainPreset,
    min_value: f64,
) -> Option<Value> {
    let mut v = json!({ "hueMin": preset.hue_min, "hueMax": preset.hue_max });
    if min_value > 0.0 {
        v["minValue"] = json!(min_value);
    }
    match parse_choice(pages, page_count) {
        PageChoice::Invalid => return None,
        PageChoice::Pages(p) => v["pages"] = json!(p),
        PageChoice::All => {}
    }
    Some(v)
}

/// Cỡ cọ trong ô (phần nghìn bề rộng trang).
pub fn parse_brush(text: &str) -> Option<f64> {
    let v: f64 = text.trim().replace(',', ".").parse().ok()?;
    (FINGER_BRUSH_MIN..=FINGER_BRUSH_MAX)
        .contains(&v)
        .then_some(v)
}

/// Thư mục mặt nạ tạm; tệp cũ hơn một giờ bị dọn khi mở hộp thoại.
fn mask_dir() -> PathBuf {
    std::env::temp_dir().join("chef-erase-masks")
}

fn sweep_masks() {
    let Ok(entries) = std::fs::read_dir(mask_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 3600);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Ghi mặt nạ thành PNG xám; trả đường dẫn.
fn write_mask(mask: &FingerMask) -> Option<String> {
    let dir = mask_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let path = dir.join(format!("mask-{}-{stamp}.png", std::process::id()));
    let gray =
        image::GrayImage::from_raw(mask.width as u32, mask.height as u32, mask.data.clone())?;
    gray.save(&path).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// Loại mực đang chọn: một trong `STAIN_PRESETS`, hoặc màu đã hút.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ink {
    Preset(usize),
    Picked,
}

pub struct EraseDialog {
    ctx: ProcessContext,
    tool: Tool,
    shape: Shape,
    page: Entity<TextInput>,
    stain_pages: Entity<TextInput>,
    brush: Entity<TextInput>,
    colour: Entity<TextInput>,
    paper_fill: bool,
    picture: Option<(usize, Picture)>,
    rects: Vec<EraseRect>,
    strokes: Vec<Stroke>,
    /// Khung đang kéo: điểm đầu và điểm hiện tại (tỉ lệ ảnh).
    drag: Option<((f64, f64), (f64, f64))>,
    drawing: bool,
    ink: Ink,
    picked: Option<([u8; 3], Option<StainPreset>)>,
    error: Option<String>,
    origin: Rc<Cell<(f32, f32)>>,
    shown: Cell<(f32, f32)>,
    focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for EraseDialog {}

impl ProcessView for EraseDialog {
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

// Chỉ số trong `focus`.
const F_TOOL_ERASE: usize = 0;
const F_TOOL_STAIN: usize = 1;
const F_SHAPE_RECT: usize = 2;
const F_SHAPE_BRUSH: usize = 3;
const F_PREVIEW: usize = 4;
const F_CLEAR: usize = 5;
const F_UNDO: usize = 6;
const F_PAPER: usize = 7;
const F_INK: usize = 8; // 8..=11: ba loại mực và màu đã hút
const F_COUNT: usize = 12;

impl EraseDialog {
    fn new(
        tool: Tool,
        ctx: ProcessContext,
        return_to: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        sweep_masks();
        let page = cx.new(|cx| TextInput::new(cx, "1"));
        if let Some(current) = ctx.target_pages.first().map(|p| (p + 1).to_string()) {
            page.update(cx, |input, cx| input.set_text(&current, cx));
        }
        let stain_pages = cx.new(|cx| TextInput::new(cx, t("pageimg.adjust.pagesPlaceholder")));
        let brush = cx.new(|cx| {
            let mut input = TextInput::new(cx, "");
            input.set_text(&format!("{FINGER_BRUSH_DEFAULT}"), cx);
            input
        });
        let colour = cx.new(|cx| {
            let mut input = TextInput::new(cx, "#ffffff");
            input.set_text("#ffffff", cx);
            input
        });
        let mut subs = Vec::new();
        for input in [&page, &stain_pages, &brush, &colour] {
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
            tool,
            shape: Shape::Rect,
            page,
            stain_pages,
            brush,
            colour,
            paper_fill: true,
            picture: None,
            rects: Vec::new(),
            strokes: Vec::new(),
            drag: None,
            drawing: false,
            ink: Ink::Preset(0),
            picked: None,
            error: None,
            origin: Rc::new(Cell::new((0.0, 0.0))),
            shown: Cell::new((0.0, 0.0)),
            focus: (0..F_COUNT).map(|_| cx.focus_handle()).collect(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn page_index(&self, cx: &Context<Self>) -> Option<usize> {
        parse_single_page(self.page.read(cx).text(), self.ctx.page_count)
    }

    /// Ảnh đang hiện, nếu đúng trang trong ô.
    fn shown_picture(&self, cx: &Context<Self>) -> Option<&Picture> {
        let page = self.page_index(cx)?;
        self.picture
            .as_ref()
            .filter(|(p, _)| *p == page)
            .map(|(_, picture)| picture)
    }

    fn show_page(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.ctx.signed {
            return;
        }
        let Some(page) = self.page_index(cx) else {
            self.error = Some(t("pageimg.erase.invalidPage"));
            cx.notify();
            return;
        };
        self.error = None;
        let ctx = self.ctx.clone();
        spawn_chain(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            vec![("pageimg.pagePreview", json!({ "pageIndex": page }))],
            |_, ok| {
                ok.data["previewPath"]
                    .as_str()
                    .and_then(page_preview::decode)
            },
            move |me, outcome, cx| {
                match outcome {
                    Ok(mut shots) => match shots.pop().flatten() {
                        Some(decoded) => {
                            me.picture = Some((page, Picture::sampled(decoded)));
                            me.rects.clear();
                            me.strokes.clear();
                            me.drag = None;
                        }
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
        if self.runner.running || self.shown_picture(cx).is_none() {
            return;
        }
        let Some(at) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) else {
            return;
        };
        match (self.tool, self.shape) {
            (Tool::Stain, _) => {
                let rgb = self.shown_picture(cx).and_then(|p| p.sample(at.0, at.1));
                if let Some(rgb) = rgb {
                    self.picked = Some((rgb, picked_preset(rgb)));
                    self.ink = Ink::Picked;
                }
            }
            (Tool::Erase, Shape::Rect) => self.drag = Some((at, at)),
            (Tool::Erase, Shape::Brush) => {
                let Some(size) = parse_brush(self.brush.read(cx).text()) else {
                    self.error = Some(t("pageimg.erase.invalidBrush"));
                    cx.notify();
                    return;
                };
                self.drawing = true;
                self.strokes.push(Stroke {
                    size,
                    points: vec![at],
                });
            }
        }
        cx.notify();
    }

    fn moved(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32()) else {
            return;
        };
        if let Some((start, _)) = self.drag {
            self.drag = Some((start, at));
            cx.notify();
        } else if self.drawing
            && let Some(stroke) = self.strokes.last_mut()
            && stroke
                .points
                .last()
                .is_none_or(|p| (p.0 - at.0).abs() + (p.1 - at.1).abs() > 0.001)
        {
            stroke.points.push(at);
            cx.notify();
        }
    }

    fn up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.fraction(ev.position.x.as_f32(), ev.position.y.as_f32());
        if let Some((start, last)) = self.drag.take() {
            if let Some(rect) = rect_from_drag(start, at.unwrap_or(last)) {
                self.rects.push(rect);
            }
            cx.notify();
        }
        if self.drawing {
            self.drawing = false;
            cx.notify();
        }
    }

    fn fill(&self, cx: &Context<Self>) -> Option<String> {
        if self.paper_fill {
            return Some("paper".into());
        }
        let text = self.colour.read(cx).text().trim().to_lowercase();
        valid_colour(&text).then_some(text)
    }

    fn preset(&self) -> Option<StainPreset> {
        match self.ink {
            Ink::Preset(i) => STAIN_PRESETS.get(i).copied(),
            Ink::Picked => self.picked.and_then(|(_, preset)| preset),
        }
    }

    fn min_value(&self, preset: StainPreset) -> f64 {
        stain_min_value(preset, self.picked.map(|(rgb, _)| rgb))
    }

    fn can_run(&self, cx: &Context<Self>) -> bool {
        if self.runner.running || self.ctx.signed {
            return false;
        }
        match self.tool {
            Tool::Erase => {
                self.shown_picture(cx).is_some()
                    && (!self.rects.is_empty() || !self.strokes.is_empty())
                    && self.fill(cx).is_some()
            }
            Tool::Stain => self.preset().is_some_and(|preset| {
                stain_apply_params(
                    self.stain_pages.read(cx).text(),
                    self.ctx.page_count,
                    preset,
                    self.min_value(preset),
                )
                .is_some()
            }),
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run(cx) {
            return;
        }
        let outcome = match self.tool {
            Tool::Erase => self.erase_params(cx).map(|p| ("pageimg.erase", p)),
            Tool::Stain => self
                .preset()
                .and_then(|preset| {
                    stain_apply_params(
                        self.stain_pages.read(cx).text(),
                        self.ctx.page_count,
                        preset,
                        self.min_value(preset),
                    )
                })
                .map(|p| ("pageimg.removeStains", p))
                .ok_or_else(|| t("pageimg.erase.invalidPages")),
        };
        match outcome {
            Ok((op_id, params)) => cx.emit(ProcessEvent::ApplyRevision { op_id, params }),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    fn erase_params(&self, cx: &Context<Self>) -> Result<Value, String> {
        let page = self
            .page_index(cx)
            .ok_or_else(|| t("pageimg.erase.invalidPage"))?;
        let picture = self
            .shown_picture(cx)
            .ok_or_else(|| t("pageimg.erase.previewEmpty"))?;
        let fill = self
            .fill(cx)
            .ok_or_else(|| t("pageimg.erase.invalidColour"))?;
        let mask_path = if self.strokes.is_empty() {
            None
        } else {
            let mask = rasterize(
                &self.strokes,
                picture.width as usize,
                picture.height as usize,
            );
            Some(write_mask(&mask).ok_or_else(|| t("pageimg.erase.maskFailed"))?)
        };
        erase_apply_params(page, &self.rects, mask_path.as_deref(), &fill)
            .ok_or_else(|| t("pageimg.erase.previewEmpty"))
    }

    fn radio(
        &self,
        group: &'static str,
        name: String,
        items: Vec<(&'static str, String, usize)>,
        selected: usize,
        on_change: impl Fn(&mut Self, usize) + 'static,
        cx: &mut Context<Self>,
    ) -> RadioGroup {
        let entity = cx.entity();
        let items = items
            .into_iter()
            .map(|(id, label, focus)| RadioItem::new(id, self.focus[focus].clone(), label))
            .collect();
        RadioGroup::new(group, name, items)
            .selected(Some(selected))
            .horizontal(true)
            .dark(self.ctx.dark)
            .on_change(move |index, _, cx| {
                entity.update(cx, |me, cx| {
                    on_change(me, index);
                    me.error = None;
                    cx.notify();
                });
            })
    }

    fn small_button(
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

    /// Ảnh trang với khung và nét cọ, nhận chuột.
    fn surface(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let colors = Colors::of(self.ctx.dark);
        let small = chef_theme::shared::TEXT_SM;
        let Some(picture) = self.shown_picture(cx) else {
            return div()
                .text_size(px(small))
                .text_color(rgba(colors.muted))
                .child(t("pageimg.erase.previewEmpty"))
                .into_any_element();
        };
        let (pw, ph) = (picture.width.max(1) as f32, picture.height.max(1) as f32);
        let scale = (SURFACE_MAX_W / pw).min(SURFACE_MAX_H / ph);
        let (w, h) = (pw * scale, ph * scale);
        self.shown.set((w, h));
        let mut rects = self.rects.clone();
        if let Some((start, end)) = self.drag
            && let Some(r) = rect_from_drag(start, end)
        {
            rects.push(r);
        }
        let strokes: Vec<(f32, Vec<(f32, f32)>)> = self
            .strokes
            .iter()
            .map(|s| {
                let width = (2.0 * s.size / 1000.0) as f32 * w;
                (
                    width,
                    s.points
                        .iter()
                        .map(|p| (p.0 as f32 * w, p.1 as f32 * h))
                        .collect(),
                )
            })
            .collect();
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
            );
        for r in &rects {
            stack = stack.child(
                div()
                    .absolute()
                    .left(px(r.x as f32 * w))
                    .top(px(r.y as f32 * h))
                    .w(px(r.w as f32 * w))
                    .h(px(r.h as f32 * h))
                    .bg(rgba(0xE5484D40))
                    .border_1()
                    .border_color(rgba(0xE5484DFF)),
            );
        }
        stack = stack.child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
                    for (width, points) in &strokes {
                        let mut b = PathBuilder::stroke(px(width.max(1.0)));
                        let mut it = points.iter();
                        let Some(first) = it.next() else { continue };
                        b.move_to(point(px(ox + first.0), px(oy + first.1)));
                        if points.len() == 1 {
                            b.line_to(point(px(ox + first.0 + 0.1), px(oy + first.1)));
                        }
                        for p in it {
                            b.line_to(point(px(ox + p.0), px(oy + p.1)));
                        }
                        if let Ok(path) = b.build() {
                            window.paint_path(path, rgba(0xE5484D80));
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        );
        a11y::register(Registered {
            id: "erase-surface".into(),
            role: "img",
            name: t_with(
                "pageimg.erase.pageAlt",
                &[(
                    "page",
                    &self.page_index(cx).map_or(0, |p| p + 1).to_string(),
                )],
            ),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(format!(
                "rects {} strokes {} size {}x{}",
                self.rects.len(),
                self.strokes.len(),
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
                    a11y::set_bounds("erase-surface", *b);
                }
            })
            .into_any_element()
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

impl Render for EraseDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let tool_index = usize::from(self.tool == Tool::Stain);
        let mut side = div().flex().flex_col().gap(px(10.)).child(self.radio(
            "erase-tool",
            t("pageimg.erase.tool"),
            vec![
                (
                    "erase-tool-erase",
                    t("pageimg.erase.toolRect"),
                    F_TOOL_ERASE,
                ),
                (
                    "erase-tool-stain",
                    t("pageimg.erase.toolStain"),
                    F_TOOL_STAIN,
                ),
            ],
            tool_index,
            |me, index| me.tool = if index == 1 { Tool::Stain } else { Tool::Erase },
            cx,
        ));
        side = side
            .child(div().w(px(140.)).child(
                TextField::new("erase-page", t("pageimg.erase.page"), self.page.clone()).dark(dark),
            ))
            .child(self.small_button(
                "erase-preview",
                F_PREVIEW,
                t("pageimg.erase.preview"),
                false,
                Self::show_page,
                cx,
            ));
        match self.tool {
            Tool::Erase => {
                let shape_index = usize::from(self.shape == Shape::Brush);
                side = side.child(self.radio(
                    "erase-shape",
                    t("pageimg.erase.shape"),
                    vec![
                        (
                            "erase-shape-rect",
                            t("pageimg.erase.shapeRect"),
                            F_SHAPE_RECT,
                        ),
                        (
                            "erase-shape-brush",
                            t("pageimg.erase.shapeBrush"),
                            F_SHAPE_BRUSH,
                        ),
                    ],
                    shape_index,
                    |me, index| {
                        me.shape = if index == 1 {
                            Shape::Brush
                        } else {
                            Shape::Rect
                        }
                    },
                    cx,
                ));
                if self.shape == Shape::Brush {
                    side = side.child(
                        div().w(px(140.)).child(
                            TextField::new(
                                "erase-brush",
                                t("pageimg.erase.brushSize"),
                                self.brush.clone(),
                            )
                            .dark(dark),
                        ),
                    );
                }
                let count = self.rects.len() + self.strokes.len();
                side = side
                    .child(status(
                        "erase-count",
                        t_with("pageimg.erase.count", &[("count", &count.to_string())]),
                        colors.muted,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.small_button(
                                "erase-undo-shape",
                                F_UNDO,
                                t("pageimg.erase.undoShape"),
                                count == 0,
                                |me, cx| {
                                    // Bỏ vùng vẽ sau cùng: nét cọ trước nếu nét cọ là cái vừa vẽ.
                                    if me.shape == Shape::Brush && me.strokes.pop().is_some() {
                                    } else if me.rects.pop().is_none() {
                                        me.strokes.pop();
                                    }
                                    cx.notify();
                                },
                                cx,
                            ))
                            .child(self.small_button(
                                "erase-clear",
                                F_CLEAR,
                                t("pageimg.erase.clear"),
                                count == 0,
                                |me, cx| {
                                    me.rects.clear();
                                    me.strokes.clear();
                                    cx.notify();
                                },
                                cx,
                            )),
                    );
                let entity = cx.entity();
                side = side.child(
                    Checkbox::new(
                        "erase-fill-paper",
                        self.focus[F_PAPER].clone(),
                        t("pageimg.erase.fillPaperGrain"),
                        if self.paper_fill {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        },
                    )
                    .dark(dark)
                    .on_change(move |state, _, cx| {
                        let on = *state == CheckState::Checked;
                        entity.update(cx, |me, cx| {
                            me.paper_fill = on;
                            cx.notify();
                        });
                    }),
                );
                if !self.paper_fill {
                    side = side.child(
                        div().w(px(140.)).child(
                            TextField::new(
                                "erase-fill-colour",
                                t("pageimg.erase.fillColour"),
                                self.colour.clone(),
                            )
                            .dark(dark),
                        ),
                    );
                }
            }
            Tool::Stain => {
                side = side
                    .child(
                        TextField::new(
                            "erase-stain-pages",
                            t("pageimg.erase.stainPages"),
                            self.stain_pages.clone(),
                        )
                        .dark(dark),
                    )
                    .child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(t("pageimg.erase.stainHint")),
                    );
                let mut inks: Vec<(&'static str, String, usize)> = STAIN_PRESETS
                    .iter()
                    .enumerate()
                    .map(|(i, preset)| {
                        let id = match preset.id {
                            "blue" => "erase-ink-blue",
                            "highlighter" => "erase-ink-highlighter",
                            _ => "erase-ink-red",
                        };
                        (
                            id,
                            t(&format!("pageimg.erase.ink_{}", preset.id)),
                            F_INK + i,
                        )
                    })
                    .collect();
                inks.push(("erase-ink-picked", t("pageimg.erase.ink_picked"), F_INK + 3));
                let selected = match self.ink {
                    Ink::Preset(i) => i,
                    Ink::Picked => 3,
                };
                side = side.child(
                    self.radio(
                        "erase-ink",
                        t("pageimg.erase.ink"),
                        inks,
                        selected,
                        |me, index| {
                            me.ink = if index == 3 {
                                Ink::Picked
                            } else {
                                Ink::Preset(index)
                            }
                        },
                        cx,
                    )
                    .horizontal(false),
                );
                side = side.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("pageimg.erase.pickHint")),
                );
                if let Some((rgb, preset)) = self.picked {
                    let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                    let (hue, _) = hue_saturation(rgb);
                    let swatch = u32::from_be_bytes([rgb[0], rgb[1], rgb[2], 0xFF]);
                    let message = match preset {
                        Some(p) => t_with(
                            "pageimg.erase.picked",
                            &[
                                ("hex", &hex),
                                ("hue", &format!("{hue:.0}")),
                                ("min", &p.hue_min.to_string()),
                                ("max", &p.hue_max.to_string()),
                            ],
                        ),
                        None => t_with("pageimg.erase.greyPick", &[("hex", &hex)]),
                    };
                    side = side.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .w(px(16.))
                                    .h(px(16.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(rgba(colors.muted))
                                    .bg(rgba(swatch)),
                            )
                            .child(status(
                                "erase-picked",
                                message,
                                if preset.is_some() {
                                    colors.text
                                } else {
                                    colors.danger
                                },
                            )),
                    );
                }
            }
        }
        if let Some(message) = self.error.clone() {
            side = side.child(status("erase-status", message, colors.danger));
        }

        let main = div().flex().flex_col().gap(px(6.)).child(self.surface(cx));
        let order: Vec<FocusHandle> = [
            self.page.read(cx).focus_handle(cx),
            self.stain_pages.read(cx).focus_handle(cx),
            self.brush.read(cx).focus_handle(cx),
            self.colour.read(cx).focus_handle(cx),
        ]
        .into_iter()
        .chain(self.focus.iter().cloned())
        .collect();
        let run_label = match self.tool {
            Tool::Erase => t("pageimg.erase.applyRect"),
            Tool::Stain => t("pageimg.erase.applyStain"),
        };
        let dialog = TaskDialog::new("erase-dialog", t("pageimg.erase.title"), dark)
            .icon("icons/eraser.svg")
            .size(Width::Xl)
            .return_focus(self.return_to.clone())
            .description(t("pageimg.erase.description"))
            .child(main)
            .side_width(280.)
            .preview(side)
            .run_label(run_label)
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại: `Custom::Erase` với công cụ Tẩy vùng, `Custom::Stains` (thay hộp thoại schema của
/// `pageimg.removeStains`) với công cụ Xóa vết màu.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    let tool = match kind {
        Custom::Erase => Tool::Erase,
        Custom::Stains => Tool::Stain,
        _ => return None,
    };
    custom_dialogs::mount(window, cx, |cx| EraseDialog::new(tool, ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_and_saturation_of_inks() {
        let (h, s) = hue_saturation([250, 230, 40]); // dạ quang vàng
        assert!((50.0..=60.0).contains(&h) && s > 0.8, "{h} {s}");
        let (h, _) = hue_saturation([30, 60, 220]); // bút xanh
        assert!((220.0..=232.0).contains(&h), "{h}");
        let (h, _) = hue_saturation([220, 30, 40]); // dấu đỏ
        assert!(!(15.0..=345.0).contains(&h), "{h}");
        assert_eq!(hue_saturation([20, 20, 20]).1, 0.0);
    }

    #[test]
    fn a_picked_colour_gives_a_span_and_grey_is_refused() {
        let yellow = picked_preset([250, 230, 40]).unwrap();
        assert!(yellow.hue_min < yellow.hue_max && yellow.hue_max - yellow.hue_min == 30);
        let red = picked_preset([220, 30, 30]).unwrap();
        assert!(red.hue_min > red.hue_max, "red wraps around 0: {red:?}");
        assert_eq!(picked_preset([20, 20, 20]), None, "black text");
        assert_eq!(picked_preset([240, 236, 228]), None, "paper");
    }

    #[test]
    fn colours_must_be_six_hex_digits() {
        assert!(valid_colour("#ffffff") && valid_colour(" #A0b1C2 "));
        assert!(!valid_colour("ffffff") && !valid_colour("#fff") && !valid_colour("#gggggg"));
    }

    #[test]
    fn strokes_become_a_mask_and_params_carry_it() {
        let stroke = Stroke {
            size: 20.0,
            points: vec![(0.1, 0.5), (0.9, 0.5)],
        };
        let mask = rasterize(&[stroke], 200, 100);
        // Cọ bán kính 20‰ của 200 = 4 px: một dải ngang dài khoảng 160 px.
        let row = &mask.data[50 * 200..51 * 200];
        assert!(row[100] == 255 && row[5] == 0 && row[195] == 0);
        assert!(mask.data[10 * 200 + 100] == 0);
        let dot = rasterize(
            &[Stroke {
                size: 20.0,
                points: vec![(0.5, 0.5)],
            }],
            200,
            100,
        );
        assert!(dot.erased_pixels() > 20);

        assert_eq!(erase_apply_params(0, &[], None, "paper"), None);
        let rect = EraseRect {
            x: 0.1,
            y: 0.2,
            w: 0.3,
            h: 0.123456,
        };
        let v = erase_apply_params(2, &[rect], Some("C:/m.png"), "#ffffff").unwrap();
        assert_eq!(v["pageIndex"], 2);
        assert_eq!(v["rects"][0]["h"], 0.1235);
        assert_eq!(v["maskPath"], "C:/m.png");
        assert_eq!(v["fill"], "#ffffff");
        let mask_only = erase_apply_params(0, &[], Some("m.png"), "paper").unwrap();
        assert!(mask_only.get("rects").is_none());
    }

    #[test]
    fn brush_and_stain_params_are_checked() {
        assert_eq!(parse_brush("24"), Some(24.0));
        assert_eq!(parse_brush("3"), None);
        assert_eq!(parse_brush("121"), None);
        let preset = STAIN_PRESETS[1];
        assert_eq!(
            stain_apply_params("", 3, preset, 0.3),
            Some(json!({ "hueMin": 45, "hueMax": 70, "minValue": 0.3 }))
        );
        assert_eq!(
            stain_apply_params("1-2", 3, STAIN_PRESETS[0], 0.0),
            Some(json!({ "hueMin": 200, "hueMax": 250, "pages": [0, 1] }))
        );
        assert_eq!(stain_apply_params("7", 3, preset, 0.3), None);
    }

    #[test]
    fn the_dark_floor_depends_on_the_ink() {
        assert_eq!(stain_min_value(STAIN_PRESETS[1], None), 0.3);
        assert_eq!(stain_min_value(STAIN_PRESETS[0], None), 0.0);
        assert_eq!(stain_min_value(STAIN_PRESETS[2], None), 0.0);
        let picked = picked_preset([231, 205, 33]).unwrap();
        assert_eq!(stain_min_value(picked, Some([231, 205, 33])), 0.45);
        let navy = picked_preset([20, 28, 72]).unwrap();
        assert_eq!(stain_min_value(navy, Some([20, 28, 72])), 0.14);
    }
}
