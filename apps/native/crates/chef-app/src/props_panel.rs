//! Bảng thuộc tính đối tượng (R7.11, D13): cột bên phải khi chế độ Chọn đối tượng hay Sửa chữ bật. Hiện
//! thuộc tính của đối tượng nội dung đang chọn (loại, cỡ, vị trí, font, điểm ảnh, lớp, độ mờ) và các việc
//! làm được với nó; mọi thay đổi là một lệnh của lõi (`content.setColor`, `content.setOpacity`,
//! `content.reorder`, `content.duplicate`, `content.delete`). Như `ObjectPanel` của bản Electron: chỉ đối
//! tượng nội dung (chữ, ảnh, hình vẽ, tô chuyển màu, form XObject); ghi chú và chữ ký có bảng riêng (D115).

use serde_json::{Value, json};

use crate::object_model::{
    ObjectKind, PageObject, bbox_size, color_params, duplicate_params, opacity_params,
    pt_to_mm_text, read_objects,
};

/// Bề rộng cột (px). Cột luôn có khi chế độ bật, kể cả khi chưa chọn gì, để trang không co giãn khi chọn.
pub const PANEL_W: f32 = 232.0;

/// Độ lệch của bản sao so với đối tượng gốc (pt), để bản sao không đè khít lên bản gốc.
pub const DUPLICATE_OFFSET: f64 = 10.0;

/// Đối tượng của câu trả lời `content.hitTest` (`data.object`), đọc như một mục của `content.listObjects`.
pub fn object_of_hit(object: &Value, page_index: usize) -> Option<PageObject> {
    read_objects(&json!({ "pageIndex": page_index, "objects": [object] }))
        .into_iter()
        .next()
}

fn kind_key(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Text => "objects.kind.text",
        ObjectKind::Image => "objects.kind.image",
        ObjectKind::Path => "objects.kind.path",
        ObjectKind::Shading => "objects.kind.shading",
        ObjectKind::Form => "objects.kind.form",
    }
}

/// Các dòng thuộc tính (nhãn, giá trị) theo loại đối tượng; `t` dịch khóa giao diện.
pub fn rows(o: &PageObject, t: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    let mm = t("objects.prop.mm");
    let (w, h) = bbox_size(&o.bbox);
    let mut out = vec![
        (t("objects.prop.kind"), t(kind_key(o.kind))),
        (
            t("objects.prop.size"),
            format!("{} × {} {mm}", pt_to_mm_text(w), pt_to_mm_text(h)),
        ),
        (
            t("objects.prop.position"),
            format!(
                "{}, {} {mm}",
                pt_to_mm_text(o.bbox[0]),
                pt_to_mm_text(o.bbox[1])
            ),
        ),
    ];
    match o.kind {
        ObjectKind::Text => {
            let size = o
                .font_size
                .map(|s| format!("{}", (s * 10.0).round() / 10.0))
                .unwrap_or_else(|| "—".into());
            out.push((
                t("objects.prop.font"),
                format!("{} · {size} pt", o.font.as_deref().unwrap_or("—")),
            ));
        }
        ObjectKind::Image => out.push((
            t("objects.prop.pixels"),
            o.pixel_size
                .map(|[w, h]| format!("{w} × {h} px"))
                .unwrap_or_else(|| "—".into()),
        )),
        _ => {}
    }
    out.push((
        t("objects.prop.layer"),
        o.layer.clone().unwrap_or_else(|| t("objects.prop.noLayer")),
    ));
    let clipped = if o.clipped {
        format!(" · {}", t("objects.prop.clipped"))
    } else {
        String::new()
    };
    out.push((
        t("objects.prop.opacity"),
        format!("{}%{clipped}", opacity_percent(o)),
    ));
    out
}

/// Độ mờ tô của đối tượng, phần trăm làm tròn.
pub fn opacity_percent(o: &PageObject) -> u32 {
    (o.opacity[0].clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Việc làm được với loại đối tượng này.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actions {
    /// Màu tô: chữ và hình vẽ.
    pub fill: bool,
    /// Màu viền: hình vẽ.
    pub stroke: bool,
    /// Chỉnh ảnh (sáng, tương phản, cắt…).
    pub image: bool,
}

pub fn actions(o: &PageObject) -> Actions {
    Actions {
        fill: matches!(o.kind, ObjectKind::Text | ObjectKind::Path),
        stroke: o.kind == ObjectKind::Path,
        image: o.kind == ObjectKind::Image,
    }
}

/// Màu nào của đối tượng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Fill,
    Stroke,
}

/// `content.setColor` cho một kênh màu (`#rrggbb`); `None` khi loại đối tượng không có kênh đó.
pub fn colour_params(o: &PageObject, channel: Channel, hex: &str) -> Option<Value> {
    let a = actions(o);
    let ids = [o.id.clone()];
    match channel {
        Channel::Fill if a.fill => color_params(&ids, Some(hex), None),
        Channel::Stroke if a.stroke => color_params(&ids, None, Some(hex)),
        _ => None,
    }
}

/// Độ mờ gõ trong ô (phần trăm, nhận dấu phẩy, có thể kèm `%`) thành 0..1; ngoài 0..100 là không hợp lệ.
pub fn parse_opacity(text: &str) -> Option<f64> {
    let t = text.trim().trim_end_matches('%').trim().replace(',', ".");
    let v: f64 = t.parse().ok()?;
    (v.is_finite() && (0.0..=100.0).contains(&v)).then_some(v / 100.0)
}

/// `content.setOpacity`.
pub fn opacity_change(o: &PageObject, opacity: f64) -> Value {
    opacity_params(std::slice::from_ref(&o.id), opacity)
}

/// `content.duplicate`, lệch `DUPLICATE_OFFSET` xuống dưới bên phải.
pub fn duplicate_change(o: &PageObject) -> Value {
    duplicate_params(
        std::slice::from_ref(&o.id),
        DUPLICATE_OFFSET,
        DUPLICATE_OFFSET,
    )
}

/// Màu đang có của một kênh (`#rrggbb` chữ thường), nếu lõi cho biết.
pub fn current_colour(o: &PageObject, channel: Channel) -> Option<String> {
    match channel {
        Channel::Fill => o.fill_color.clone(),
        Channel::Stroke => o.stroke_color.clone(),
    }
    .map(|c| c.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str) -> String {
        key.rsplit('.').next().unwrap_or(key).to_string()
    }

    fn hit(kind: &str, extra: Value) -> PageObject {
        let mut o = json!({
            "id": "p0:o3:abc",
            "kind": kind,
            "bbox": [72.0, 100.0, 144.0, 136.0],
            "layer": null,
            "clipped": false,
            "opacity": [0.5, 1.0],
            "editable": true,
        });
        if let (Some(o), Some(extra)) = (o.as_object_mut(), extra.as_object()) {
            for (k, v) in extra {
                o.insert(k.clone(), v.clone());
            }
        }
        object_of_hit(&o, 2).expect("object")
    }

    #[test]
    fn rows_follow_the_kind() {
        let text = hit(
            "text",
            json!({ "font": "Helvetica", "fontSize": 11.0, "fillColor": "#112233" }),
        );
        let r = rows(&text, &t);
        assert_eq!(r[0], ("kind".into(), "text".into()));
        assert_eq!(r[1], ("size".into(), "25,4 × 12,7 mm".into()));
        assert_eq!(r[2], ("position".into(), "25,4, 35,3 mm".into()));
        assert_eq!(r[3], ("font".into(), "Helvetica · 11 pt".into()));
        assert_eq!(r[4], ("layer".into(), "noLayer".into()));
        assert_eq!(r[5], ("opacity".into(), "50%".into()));
        assert_eq!(text.page_index, 2);

        let image = hit(
            "image",
            json!({ "pixelSize": [640, 480], "layer": "Logo", "clipped": true }),
        );
        let r = rows(&image, &t);
        assert_eq!(r[3], ("pixels".into(), "640 × 480 px".into()));
        assert_eq!(r[4], ("layer".into(), "Logo".into()));
        assert_eq!(r[5], ("opacity".into(), "50% · clipped".into()));

        let path = hit("path", json!({}));
        assert_eq!(rows(&path, &t).len(), 5, "no font or pixel row for a path");
    }

    #[test]
    fn actions_follow_the_kind() {
        let a = |k| actions(&hit(k, json!({})));
        assert_eq!(
            a("text"),
            Actions {
                fill: true,
                stroke: false,
                image: false
            }
        );
        assert_eq!(
            a("path"),
            Actions {
                fill: true,
                stroke: true,
                image: false
            }
        );
        assert_eq!(
            a("image"),
            Actions {
                fill: false,
                stroke: false,
                image: true
            }
        );
        assert_eq!(
            a("shading"),
            Actions {
                fill: false,
                stroke: false,
                image: false
            }
        );
    }

    #[test]
    fn changes_are_core_params_for_this_object() {
        let path = hit(
            "path",
            json!({ "fillColor": "#FF0000", "strokeColor": "#000000" }),
        );
        assert_eq!(
            colour_params(&path, Channel::Fill, "#00aa00"),
            Some(json!({ "ids": ["p0:o3:abc"], "fill": "#00aa00" }))
        );
        assert_eq!(
            colour_params(&path, Channel::Stroke, "#0000ff"),
            Some(json!({ "ids": ["p0:o3:abc"], "stroke": "#0000ff" }))
        );
        let text = hit("text", json!({}));
        assert_eq!(colour_params(&text, Channel::Stroke, "#0000ff"), None);
        assert_eq!(
            colour_params(&hit("image", json!({})), Channel::Fill, "#000000"),
            None
        );
        assert_eq!(
            opacity_change(&path, 0.25),
            json!({ "ids": ["p0:o3:abc"], "opacity": 0.25 })
        );
        assert_eq!(
            duplicate_change(&path),
            json!({ "ids": ["p0:o3:abc"], "dx": 10.0, "dy": 10.0 })
        );
        assert_eq!(
            current_colour(&path, Channel::Fill).as_deref(),
            Some("#ff0000")
        );
    }

    #[test]
    fn opacity_text_is_a_percent() {
        assert_eq!(parse_opacity("50"), Some(0.5));
        assert_eq!(parse_opacity(" 37,5 % "), Some(0.375));
        assert_eq!(parse_opacity("0"), Some(0.0));
        assert_eq!(parse_opacity("100%"), Some(1.0));
        assert_eq!(parse_opacity("101"), None);
        assert_eq!(parse_opacity("-1"), None);
        assert_eq!(parse_opacity("abc"), None);
        assert_eq!(opacity_percent(&hit("path", json!({}))), 50);
    }
}
