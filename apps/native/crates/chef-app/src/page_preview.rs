//! Ảnh xem trước của các hộp thoại sửa ảnh trang (R8.01, R8.02): đọc PNG lõi ghi ra và vẽ cặp trước/sau.
//!
//! Lõi ghi PNG vào thư mục của phiên; phiên tạm đóng là mất thư mục, nên `decode` được gọi trên luồng nền
//! ngay sau mỗi bước của `process::spawn_chain`, trước khi phiên đóng.

use std::sync::Arc;

use chef_ui::a11y::{self, Registered};
use chef_ui::i18n::t;
use gpui::{Div, RenderImage, div, img, prelude::*, px, rgba};

use crate::process::Colors;

/// Ảnh đã giải (BGRA cho GPUI) và độ sáng trung bình 0..255 (cho a11y và kiểm thử).
pub struct Decoded {
    bgra: image::RgbaImage,
    mean: f64,
}

/// Đọc và giải một PNG. `None` khi không đọc được.
pub fn decode(path: &str) -> Option<Decoded> {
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

/// Ảnh sẵn để vẽ.
pub struct Picture {
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
    mean: f64,
}

impl Picture {
    pub fn of(decoded: Decoded) -> Self {
        let (width, height) = decoded.bgra.dimensions();
        Self {
            image: Arc::new(RenderImage::new(vec![image::Frame::new(decoded.bgra)])),
            width,
            height,
            mean: decoded.mean,
        }
    }
}

/// Cặp ảnh Trước và Sau xếp dọc (cột bên của hộp thoại); chưa có ảnh trước thì là lời nhắc bấm Xem trước.
/// Mỗi ảnh đăng ký a11y `role: img` với giá trị "RxC mean M".
pub fn pair(
    before: (&'static str, &Option<Picture>),
    after: (&'static str, &Option<Picture>),
    dark: bool,
) -> Div {
    let colors = Colors::of(dark);
    let small = chef_theme::shared::TEXT_SM;
    if before.1.is_none() {
        return div()
            .text_size(px(small))
            .text_color(rgba(colors.muted))
            .child(t("pageimg.adjust.previewEmpty"));
    }
    let mut column = div().flex().flex_col().gap(px(8.));
    for ((id, picture), label) in [
        (before, t("pageimg.adjust.before")),
        (after, t("pageimg.adjust.after")),
    ] {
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
        column = column.child(cell);
    }
    column
}
