//! Ô vẽ chữ ký bằng chuột hoặc bút (R6.07, I19): ghi các nét thành `RawPoint`, vẽ lại bằng đường gấp khúc.
//! Ảnh PNG do lõi dựng (`image.fromStrokes`); ô này chỉ giữ nét và trả cho hộp thoại thư viện.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use chef_ui::a11y::{self, Registered};
use gpui::{
    Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    PathBuilder, Render, Styled, Window, canvas, div, point, prelude::*, px, rgba,
};

use crate::sig_library_model::RawPoint;

/// Cỡ ô vẽ theo điểm giao diện; cũng là cỡ canvas gửi cho lõi.
pub const PAD_WIDTH: f32 = 440.0;
pub const PAD_HEIGHT: f32 = 150.0;
/// Giới hạn để một lần vẽ quá tay không làm treo lõi.
const MAX_POINTS: usize = 20_000;

pub struct DrawPad {
    strokes: Vec<Vec<RawPoint>>,
    drawing: bool,
    began: Instant,
    /// Gốc của ô trong cửa sổ, do bước đo sau layout cập nhật.
    origin: Rc<Cell<(f32, f32)>>,
    dark: bool,
}

impl DrawPad {
    pub fn new(dark: bool) -> Self {
        Self {
            strokes: Vec::new(),
            drawing: false,
            began: Instant::now(),
            origin: Rc::new(Cell::new((0.0, 0.0))),
            dark,
        }
    }

    pub fn strokes(&self) -> &[Vec<RawPoint>] {
        &self.strokes
    }

    pub fn is_empty(&self) -> bool {
        self.strokes.iter().all(Vec::is_empty)
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.strokes.clear();
        self.drawing = false;
        cx.notify();
    }

    fn total_points(&self) -> usize {
        self.strokes.iter().map(Vec::len).sum()
    }

    fn local(&self, x: f32, y: f32) -> (f64, f64) {
        let (ox, oy) = self.origin.get();
        (
            f64::from((x - ox).clamp(0.0, PAD_WIDTH)),
            f64::from((y - oy).clamp(0.0, PAD_HEIGHT)),
        )
    }

    fn push(&mut self, x: f32, y: f32, new_stroke: bool) {
        if self.total_points() >= MAX_POINTS {
            return;
        }
        let (x, y) = self.local(x, y);
        let p = RawPoint {
            x,
            y,
            t: self.began.elapsed().as_secs_f64() * 1000.0,
            pressure: 0.0,
            pointer_type: "mouse".into(),
        };
        if new_stroke || self.strokes.is_empty() {
            self.strokes.push(vec![p]);
        } else if let Some(last) = self.strokes.last_mut() {
            // Bỏ điểm trùng vị trí để nét không phình ra khi chuột đứng yên.
            if last
                .last()
                .is_none_or(|q| (q.x - p.x).abs() + (q.y - p.y).abs() >= 0.5)
            {
                last.push(p);
            }
        }
    }

    fn down(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.drawing = true;
        self.push(ev.position.x.as_f32(), ev.position.y.as_f32(), true);
        cx.notify();
    }

    fn moved(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drawing {
            self.push(ev.position.x.as_f32(), ev.position.y.as_f32(), false);
            cx.notify();
        }
    }

    fn up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drawing {
            self.push(ev.position.x.as_f32(), ev.position.y.as_f32(), false);
            self.drawing = false;
            cx.notify();
        }
    }
}

impl Render for DrawPad {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // R6.07: E2E đo thời gian dựng của ô vẽ khi kéo chuột (lệnh `resetrendertiming`).
        let _render_timer = crate::debug::render_timer();
        let paper = if self.dark { 0x1E2229FF } else { 0xFFFFFFFF };
        let border = if self.dark { 0x3A404AFF } else { 0xCBD2DCFF };
        let ink = if self.dark { 0x9DB4FFFF } else { 0x1F3A93FF };
        let strokes: Vec<Vec<(f32, f32)>> = self
            .strokes
            .iter()
            .map(|s| s.iter().map(|p| (p.x as f32, p.y as f32)).collect())
            .collect();
        let origin = self.origin.clone();
        a11y::register(Registered {
            id: "lib-pad".into(),
            role: "button",
            name: "pad".into(),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(format!(
                "{}:{}",
                self.strokes.iter().filter(|s| !s.is_empty()).count(),
                self.total_points()
            )),
            bounds: None,
        });
        let pad = div()
            .relative()
            .w(px(PAD_WIDTH))
            .h(px(PAD_HEIGHT))
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(border))
            .bg(rgba(paper))
            .cursor_crosshair()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_move(cx.listener(Self::moved))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::up))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
                        for stroke in &strokes {
                            let mut b = PathBuilder::stroke(px(2.5));
                            let mut it = stroke.iter();
                            let Some(first) = it.next() else { continue };
                            b.move_to(point(px(ox + first.0), px(oy + first.1)));
                            if stroke.len() == 1 {
                                // Một chấm: đoạn rất ngắn để vẫn thấy.
                                b.line_to(point(px(ox + first.0 + 0.1), px(oy + first.1)));
                            }
                            for p in it {
                                b.line_to(point(px(ox + p.0), px(oy + p.1)));
                            }
                            if let Ok(path) = b.build() {
                                window.paint_path(path, rgba(ink));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        div()
            .flex_none()
            .child(pad)
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(b) = bounds.first() {
                    origin.set((b.origin.x.as_f32() + 1.0, b.origin.y.as_f32() + 1.0));
                    a11y::set_bounds("lib-pad", *b);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_pad_is_empty_and_keeps_its_size() {
        let pad = DrawPad::new(false);
        assert!(pad.is_empty());
        assert!(pad.strokes().is_empty());
    }

    #[test]
    fn points_are_clamped_to_the_pad_and_repeats_are_dropped() {
        let mut pad = DrawPad::new(false);
        pad.origin.set((10.0, 20.0));
        pad.push(10.0, 20.0, true);
        pad.push(10.1, 20.1, false);
        pad.push(5000.0, -50.0, false);
        let s = &pad.strokes()[0];
        assert_eq!(s.len(), 2, "điểm trùng bị bỏ");
        assert_eq!((s[1].x, s[1].y), (f64::from(PAD_WIDTH), 0.0));
        assert!(!pad.is_empty());
        pad.push(1.0, 1.0, true);
        assert_eq!(pad.strokes().len(), 2, "nét mới bắt đầu nét mới");
    }

    #[test]
    fn the_point_budget_stops_runaway_drawing() {
        let mut pad = DrawPad::new(false);
        pad.push(0.0, 0.0, true);
        for i in 0..(MAX_POINTS + 50) {
            pad.push(
                (i % 400) as f32,
                (i % 130) as f32 + 0.7 * (i % 3) as f32,
                false,
            );
        }
        assert!(pad.total_points() <= MAX_POINTS);
    }
}
