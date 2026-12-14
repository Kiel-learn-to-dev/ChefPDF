//! Sửa bốn góc trên ảnh trang, dùng chung cho Nắn phối cảnh (R8.03) và Duyệt cắt trang (R8.17): đọc góc
//! `cornersFraction` của lõi, chọn góc gần chỗ bấm, ánh xạ chuột sang tỉ lệ ảnh, vẽ ảnh với tứ giác và
//! nắm. Tọa độ góc là tỉ lệ 0..1 của ảnh, thứ tự TL, TR, BR, BL như `pageimg.crop`.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Div, PathBuilder, canvas, div, img, point, prelude::*, px, rgba};
use serde_json::{Value, json};

use crate::crop_geometry::Point;
use crate::page_preview::Picture;

/// Bấm trong bán kính này (điểm ảnh màn hình) quanh một góc là kéo góc đó.
pub const GRAB_RADIUS: f32 = 24.0;
const HANDLE: f32 = 12.0;
/// Màu viền tứ giác hợp lệ và không hợp lệ (hoặc cần xem lại).
pub const GOOD: u32 = 0x2E9E5BFF;
pub const BAD: u32 = 0xE5484DFF;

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

pub fn corners_json(corners: &[Point; 4]) -> Value {
    let r = |v: f64| (v * 100_000.0).round() / 100_000.0;
    Value::Array(
        corners
            .iter()
            .map(|c| json!({ "x": r(c.x), "y": r(c.y) }))
            .collect(),
    )
}

/// Bốn góc dạng "x,y x,y x,y x,y" (tỉ lệ, 4 chữ số) cho a11y và E2E.
pub fn corners_text(corners: &[Point; 4]) -> String {
    corners
        .iter()
        .map(|c| format!("{:.4},{:.4}", c.x, c.y))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ánh xạ giữa tọa độ cửa sổ và tỉ lệ của một ảnh đang hiện (gốc và cỡ cập nhật khi vẽ).
#[derive(Clone, Default)]
pub struct SurfaceMap {
    origin: Rc<Cell<(f32, f32)>>,
    shown: Rc<Cell<(f32, f32)>>,
}

impl SurfaceMap {
    pub fn set_shown(&self, w: f32, h: f32) {
        self.shown.set((w, h));
    }

    pub fn set_origin(&self, x: f32, y: f32) {
        self.origin.set((x, y));
    }

    /// Điểm chuột (tọa độ cửa sổ) thành tỉ lệ ảnh, kẹp trong 0..1.
    pub fn fraction(&self, x: f32, y: f32) -> Option<(f64, f64)> {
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

    /// Góc bị bấm trúng (trong [`GRAB_RADIUS`]).
    pub fn grab(&self, corners: &[Point; 4], at: (f64, f64)) -> Option<usize> {
        let (w, h) = self.shown.get();
        nearest_corner(corners, at, w, h, GRAB_RADIUS)
    }
}

/// Ảnh cỡ `w` x `h` (điểm ảnh màn hình) với tứ giác viền `colour` và, nếu `handles`, bốn nắm tròn.
pub fn quad_layer(
    picture: &Picture,
    corners: &[Point; 4],
    (w, h): (f32, f32),
    colour: u32,
    handles: bool,
) -> Div {
    let quad: Vec<(f32, f32)> = corners
        .iter()
        .map(|c| (c.x as f32 * w, c.y as f32 * h))
        .collect();
    let stroke = if handles { 2.0 } else { 1.5 };
    let mut stack = div()
        .relative()
        .w(px(w))
        .h(px(h))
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
                    let mut b = PathBuilder::stroke(px(stroke));
                    b.move_to(point(px(ox + quad[0].0), px(oy + quad[0].1)));
                    for p in quad.iter().skip(1).chain(quad.first()) {
                        b.line_to(point(px(ox + p.0), px(oy + p.1)));
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, rgba(colour));
                    }
                },
            )
            .absolute()
            .size_full(),
        );
    if handles {
        for c in corners {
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
                    .border_color(rgba(colour)),
            );
        }
    }
    stack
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
    fn corners_are_written_with_four_decimals() {
        assert_eq!(
            corners_text(&full_page()),
            "0.0000,0.0000 1.0000,0.0000 1.0000,1.0000 0.0000,1.0000"
        );
    }
}
