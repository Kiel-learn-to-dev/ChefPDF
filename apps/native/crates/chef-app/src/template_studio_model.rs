//! Logic thuần của Studio mẫu chữ ký (R6.11, R6.13): bật tắt dòng thông tin, cỡ chữ, mục mới, mẫu mặc định.
//! Mẫu là JSON của lõi (`sign_template_model`); danh sách mục `{id, name, template, certFingerprint?}` nằm
//! trong `settings.json` khóa `signTemplates`, mẫu mặc định là id ở khóa `signTemplateDefault`.

use serde_json::{Value, json};

use crate::sign_template_model::{
    LINE_SOURCES, MAX_TEMPLATE_LINES, default_template, normalize_template,
};

/// Các nguồn bật tắt được trong Studio (bỏ dòng tùy ý, cần chữ riêng).
pub const STUDIO_SOURCES: [&str; 8] = [
    LINE_SOURCES[0],
    LINE_SOURCES[1],
    LINE_SOURCES[2],
    LINE_SOURCES[3],
    LINE_SOURCES[4],
    LINE_SOURCES[5],
    LINE_SOURCES[6],
    LINE_SOURCES[7],
];

/// Các cỡ chữ chọn nhanh (điểm).
pub const FONT_SIZES: [f64; 5] = [7.0, 8.0, 9.0, 10.0, 12.0];

/// Nguồn `source` đang hiện trong mẫu (có dòng và không bị tắt).
pub fn line_enabled(template: &Value, source: &str) -> bool {
    template
        .get("lines")
        .and_then(Value::as_array)
        .is_some_and(|lines| {
            lines.iter().any(|l| {
                l.get("source").and_then(Value::as_str) == Some(source)
                    && l.get("enabled").and_then(Value::as_bool) != Some(false)
            })
        })
}

/// Bật hoặc tắt nguồn `source`. Chưa có dòng và bật thì thêm cuối (nếu chưa đủ số dòng tối đa); chưa có
/// dòng và tắt thì giữ nguyên.
pub fn set_line(template: &Value, source: &str, on: bool) -> Value {
    let mut t = template.clone();
    let mut lines: Vec<Value> = t
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(l) = lines
        .iter_mut()
        .find(|l| l.get("source").and_then(Value::as_str) == Some(source))
    {
        l["enabled"] = on.into();
    } else if on && lines.len() < MAX_TEMPLATE_LINES {
        lines.push(json!({"source": source, "enabled": true}));
    }
    t["lines"] = Value::Array(lines);
    t
}

/// Chữ riêng (`text`) của dòng đầu tiên khớp `source` (với `custom`, bỏ qua dòng đang tắt).
pub fn line_text(template: &Value, source: &str) -> String {
    template
        .get("lines")
        .and_then(Value::as_array)
        .and_then(|lines| {
            lines.iter().find_map(|l| {
                if l.get("source").and_then(Value::as_str) != Some(source) {
                    return None;
                }
                if source == "custom" && l.get("enabled").and_then(Value::as_bool) == Some(false) {
                    return None;
                }
                l.get("text")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            })
        })
        .unwrap_or_default()
}

/// Đặt hoặc xóa chữ thay thế (`text`) cho một nguồn (R6.13):
/// - Với `custom`: xóa các dòng `custom` cũ; nếu `text` không rỗng và chưa đầy thì thêm lại đúng một dòng.
///   Không bao giờ để dòng `custom` rỗng vì lõi từ chối.
/// - Với nguồn khác (như `signerName`): cập nhật hoặc xóa khóa `text` trên dòng có sẵn (giữ nguyên thứ tự
///   và `enabled`); nếu chưa có dòng mà `text` không rỗng thì thêm vào cuối khi còn chỗ.
pub fn set_line_text(template: &Value, source: &str, text: &str) -> Value {
    let mut t = template.clone();
    let trimmed: String = text.trim().chars().take(500).collect();
    let mut lines: Vec<Value> = t
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if source == "custom" {
        lines.retain(|l| l.get("source").and_then(Value::as_str) != Some("custom"));
        if !trimmed.is_empty() && lines.len() < MAX_TEMPLATE_LINES {
            lines.push(json!({"source": "custom", "enabled": true, "text": trimmed}));
        }
    } else if let Some(line) = lines
        .iter_mut()
        .find(|l| l.get("source").and_then(Value::as_str) == Some(source))
        && let Some(obj) = line.as_object_mut()
    {
        if trimmed.is_empty() {
            obj.remove("text");
        } else {
            obj.insert("text".into(), trimmed.into());
        }
    } else if !trimmed.is_empty() && lines.len() < MAX_TEMPLATE_LINES {
        lines.push(json!({"source": source, "enabled": true, "text": trimmed}));
    }
    t["lines"] = Value::Array(lines);
    t
}

/// Dấu vân tay chứng thư gắn với một mục mẫu, nếu có.
pub fn entry_cert_fingerprint(entry: &Value) -> Option<&str> {
    entry
        .get("certFingerprint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Đổi giây UNIX + độ lệch múi giờ (phút) sang `DateParts` theo lịch Gregory (giống `cert_model.rs`).
pub fn date_parts_from_unix(
    unix_secs: i64,
    offset_min: i32,
) -> crate::sign_template_model::DateParts {
    let local = unix_secs + i64::from(offset_min) * 60;
    let z = local.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (if month <= 2 { y + 1 } else { y }) as i32;
    let secs = local.rem_euclid(86_400);
    crate::sign_template_model::DateParts {
        year,
        month,
        day,
        hour: (secs / 3600) as u32,
        minute: (secs % 3600 / 60) as u32,
        second: (secs % 60) as u32,
        offset_min,
    }
}

/// Chỉ số cỡ chữ gần nhất trong `FONT_SIZES`.
pub fn size_index(template: &Value) -> usize {
    let size = template
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(9.0);
    FONT_SIZES
        .iter()
        .enumerate()
        .min_by(|a, b| {
            (a.1 - size)
                .abs()
                .partial_cmp(&(b.1 - size).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(2, |(i, _)| i)
}

/// Đặt cỡ chữ; cỡ nhỏ nhất không vượt cỡ chữ (lõi từ chối ngược lại).
pub fn set_size(template: &Value, index: usize) -> Value {
    let mut t = template.clone();
    let size = FONT_SIZES.get(index).copied().unwrap_or(9.0);
    t["fontSize"] = json!(size);
    if t.get("minFontSize").and_then(Value::as_f64).unwrap_or(5.0) > size {
        t["minFontSize"] = json!(size);
    }
    t
}

/// Màu chọn nhanh cho chữ và viền: (mã màu, khóa i18n).
pub const COLOR_CHOICES: [(&str, &str); 5] = [
    ("#000000", "tpl.colors.black"),
    ("#1F3A93", "tpl.colors.blue"),
    ("#C62828", "tpl.colors.red"),
    ("#1E8E3E", "tpl.colors.green"),
    ("#555555", "tpl.colors.gray"),
];

/// Chỉ số của `hex` trong `COLOR_CHOICES` (không phân biệt hoa thường); 0 khi không có.
pub fn color_index(hex: Option<&str>) -> usize {
    hex.and_then(|h| {
        COLOR_CHOICES
            .iter()
            .position(|(c, _)| c.eq_ignore_ascii_case(h))
    })
    .unwrap_or(0)
}

/// Đặt màu chữ theo chỉ số trong `COLOR_CHOICES`.
pub fn set_text_color(template: &Value, index: usize) -> Value {
    let mut t = template.clone();
    if let Some((hex, _)) = COLOR_CHOICES.get(index) {
        t["textColor"] = (*hex).into();
    }
    t
}

/// Đặt màu viền; mẫu không có viền thì giữ nguyên (bật viền ở hộp "Viền").
pub fn set_border_color(template: &Value, index: usize) -> Value {
    let mut t = template.clone();
    if let (Some((hex, _)), Some(border)) = (
        COLOR_CHOICES.get(index),
        t.get_mut("border").filter(|b| b.is_object()),
    ) {
        border["color"] = (*hex).into();
    }
    t
}

/// Đặt màu dấu ✓ hợp lệ theo chỉ số trong `COLOR_CHOICES`.
pub fn set_check_color(template: &Value, index: usize) -> Value {
    let mut t = template.clone();
    if let Some((hex, _)) = COLOR_CHOICES.get(index) {
        t["checkColor"] = (*hex).into();
    }
    t
}

/// Số mục thư viện đưa ra chọn cho mỗi ô (ảnh, logo) trong Studio.
pub const LIBRARY_CHOICES: usize = 6;

/// Ô ảnh của mẫu lấy từ thư viện chữ ký, khóa trong `libraryRefs` (cùng dạng với Electron).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Ảnh chữ ký hoặc con dấu trong khung (đặt theo `layout`).
    Image,
    /// Logo ở cột phải của khung.
    Logo,
}

impl Slot {
    pub fn key(self) -> &'static str {
        match self {
            Slot::Image => "image",
            Slot::Logo => "logo",
        }
    }
}

/// Id mục thư viện của ô `slot` trong một mục mẫu (`libraryRefs.<slot>`).
pub fn library_ref(entry: &Value, slot: Slot) -> Option<String> {
    entry
        .get("libraryRefs")
        .and_then(|r| r.get(slot.key()))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Đặt hoặc bỏ ô `slot` của mục mẫu; giữ các tham chiếu khác, bỏ hẳn `libraryRefs` khi rỗng.
pub fn with_library_ref(entry: &Value, slot: Slot, id: Option<&str>) -> Value {
    let mut out = entry.clone();
    let mut refs = out
        .get("libraryRefs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match id.filter(|s| !s.is_empty()) {
        Some(id) => {
            refs.insert(slot.key().into(), id.into());
        }
        None => {
            refs.remove(slot.key());
        }
    }
    if let Some(o) = out.as_object_mut() {
        if refs.is_empty() {
            o.remove("libraryRefs");
        } else {
            o.insert("libraryRefs".into(), Value::Object(refs));
        }
    }
    out
}

/// Mục thư viện đưa ra cho ô `slot`, như Electron: mọi mục, loại hợp với ô lên trước (ô logo: mục loại
/// "logo"; ô ảnh: các loại còn lại). Nhờ vậy logo vẫn dùng làm ảnh nền mờ được (ô ảnh + "Ảnh làm nền").
pub fn slot_items(items: &[crate::sig_library::Item], slot: Slot) -> Vec<crate::sig_library::Item> {
    let fits = |i: &&crate::sig_library::Item| (i.kind == "logo") == (slot == Slot::Logo);
    items
        .iter()
        .filter(fits)
        .chain(items.iter().filter(|i| !fits(i)))
        .take(LIBRARY_CHOICES)
        .cloned()
        .collect()
}

/// Nền khung chọn nhanh: (màu, độ đậm, khóa i18n). Chỉ số 0 là trong suốt.
pub const BACKGROUNDS: [(&str, f64, &str); 4] = [
    ("#FFFFFF", 0.0, "tpl.backgrounds.none"),
    ("#FFFFFF", 1.0, "tpl.backgrounds.white"),
    ("#F1F3F4", 1.0, "tpl.backgrounds.gray"),
    ("#FFF8E1", 1.0, "tpl.backgrounds.cream"),
];

/// Chỉ số nền của mẫu trong `BACKGROUNDS`: độ đậm 0 là trong suốt; màu lạ thì về 0.
pub fn background_index(template: &Value) -> usize {
    let opacity = template
        .pointer("/background/opacity")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if opacity <= 0.0 {
        return 0;
    }
    let color = template
        .pointer("/background/color")
        .and_then(Value::as_str)
        .unwrap_or("");
    BACKGROUNDS
        .iter()
        .skip(1)
        .position(|(c, _, _)| c.eq_ignore_ascii_case(color))
        .map_or(0, |i| i + 1)
}

/// Đặt nền theo chỉ số trong `BACKGROUNDS`.
pub fn set_background(template: &Value, index: usize) -> Value {
    let mut t = template.clone();
    if let Some((color, opacity, _)) = BACKGROUNDS.get(index) {
        t["background"] = json!({"color": color, "opacity": opacity});
    }
    t
}

/// Mục mới với mẫu mặc định của lõi.
pub fn new_entry(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "template": default_template(Some(name))})
}

/// Mẫu (đã chuẩn hóa) của một mục.
pub fn entry_template(entry: &Value) -> Value {
    normalize_template(entry.get("template").unwrap_or(&Value::Null)).template
}

pub fn entry_name(entry: &Value) -> String {
    entry
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn entry_id(entry: &Value) -> String {
    entry
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Lưu bản nháp vào mục: đổi tên, đặt tiêu đề (rỗng là bỏ tiêu đề), chuẩn hóa mẫu.
pub fn save_draft(entry: &Value, draft: &Value, name: &str, header: &str) -> Value {
    let name = crate::sign_template_view::clean_name(name).unwrap_or_else(|| entry_name(entry));
    let mut template = draft.clone();
    template["name"] = name.clone().into();
    template["header"] = if header.trim().is_empty() {
        Value::Null
    } else {
        header.trim().into()
    };
    let mut out = entry.clone();
    out["name"] = name.into();
    out["template"] = normalize_template(&template).template;
    out
}

/// Mẫu mặc định để ký: mẫu có id `default_id`, nếu còn trong danh sách.
pub fn default_template_of<'a>(list: &'a [Value], default_id: &str) -> Option<&'a Value> {
    if default_id.is_empty() {
        return None;
    }
    list.iter().find(|e| entry_id(e) == default_id)
}

/// Mã mới từ bộ đếm nanosecond (đủ ngẫu nhiên cho tên mục; `add_entry` vẫn chặn trùng).
pub fn fresh_id() -> String {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
        | 1;
    crate::sign_template_view::new_template_id(|| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as u32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_toggle_without_losing_order() {
        let t = default_template(None);
        assert!(line_enabled(&t, "signerName") && line_enabled(&t, "date"));
        assert!(!line_enabled(&t, "organization"));
        let t = set_line(&t, "organization", true);
        assert!(line_enabled(&t, "organization"));
        assert_eq!(t["lines"].as_array().unwrap().len(), 3);
        let t = set_line(&t, "signerName", false);
        assert!(!line_enabled(&t, "signerName"));
        assert_eq!(
            t["lines"][0]["source"], "signerName",
            "dòng tắt vẫn giữ chỗ"
        );
        // Tắt một nguồn chưa có không thêm dòng.
        assert_eq!(set_line(&t, "reason", false)["lines"], t["lines"]);
    }

    #[test]
    fn line_count_is_capped() {
        let mut t = default_template(None);
        for i in 0..MAX_TEMPLATE_LINES {
            let mut lines = t["lines"].as_array().unwrap().clone();
            lines.push(json!({"source": "custom", "enabled": true, "text": format!("x{i}")}));
            t["lines"] = Value::Array(lines);
        }
        let n = t["lines"].as_array().unwrap().len();
        assert_eq!(
            set_line(&t, "reason", true)["lines"]
                .as_array()
                .unwrap()
                .len(),
            n
        );
    }

    #[test]
    fn size_helpers_keep_the_minimum_below_the_size() {
        let t = default_template(None);
        assert_eq!(FONT_SIZES[size_index(&t)], 9.0);
        let small = set_size(&t, 0);
        assert_eq!(small["fontSize"], 7.0);
        assert_eq!(small["minFontSize"], 5);
        let mut t2 = default_template(None);
        t2["minFontSize"] = json!(8.0);
        assert_eq!(set_size(&t2, 0)["minFontSize"], 7.0);
        assert_eq!(size_index(&json!({"fontSize": 11.6})), 4);
    }

    #[test]
    fn saving_a_draft_renames_and_clears_an_empty_header() {
        let entry = new_entry("t1", "Cũ");
        let draft = set_line(&entry_template(&entry), "organization", true);
        let saved = save_draft(&entry, &draft, "  Mẫu A  ", "   ");
        assert_eq!(entry_name(&saved), "Mẫu A");
        assert_eq!(saved["template"]["name"], "Mẫu A");
        assert!(saved["template"]["header"].is_null());
        assert!(line_enabled(&saved["template"], "organization"));
        assert_eq!(entry_id(&saved), "t1");
        let kept = save_draft(&entry, &draft, "   ", "Ký bởi");
        assert_eq!(entry_name(&kept), "Cũ", "tên rỗng giữ tên cũ");
        assert_eq!(kept["template"]["header"], "Ký bởi");
    }

    #[test]
    fn colour_helpers_pick_presets_and_keep_the_rest() {
        let t = default_template(None);
        assert_eq!(color_index(t["textColor"].as_str()), 0);
        assert_eq!(color_index(t["border"]["color"].as_str()), 1);
        assert_eq!(
            color_index(Some("#c62828")),
            2,
            "không phân biệt hoa thường"
        );
        assert_eq!(color_index(Some("#123456")), 0);
        let red = set_text_color(&t, 2);
        assert_eq!(red["textColor"], "#C62828");
        assert_eq!(red["bold"], t["bold"]);
        let green_border = set_border_color(&t, 3);
        assert_eq!(green_border["border"]["color"], "#1E8E3E");
        assert_eq!(green_border["border"]["width"], t["border"]["width"]);
        let mut none = t.clone();
        none["border"] = Value::Null;
        assert!(set_border_color(&none, 3)["border"].is_null());
        assert_eq!(set_text_color(&t, 99), t, "chỉ số sai không đổi gì");
    }

    #[test]
    fn library_refs_are_set_cleared_and_keep_the_other_slot() {
        let entry = new_entry("t1", "A");
        assert_eq!(library_ref(&entry, Slot::Logo), None);
        let with = with_library_ref(&entry, Slot::Logo, Some("0123456789abcdef"));
        assert_eq!(
            library_ref(&with, Slot::Logo).as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(library_ref(&with, Slot::Image), None);
        assert_eq!(with["template"], entry["template"]);
        let cleared = with_library_ref(&with, Slot::Logo, None);
        assert!(cleared.get("libraryRefs").is_none(), "rỗng thì bỏ hẳn");
        let both = with_library_ref(&with, Slot::Image, Some("fedcba9876543210"));
        let kept = with_library_ref(&both, Slot::Logo, Some(""));
        assert_eq!(kept["libraryRefs"], json!({"image": "fedcba9876543210"}));
        // Dữ liệu cũ có ô rỗng coi như không có.
        assert_eq!(
            library_ref(&json!({"libraryRefs": {"logo": ""}}), Slot::Logo),
            None
        );
    }

    #[test]
    fn logo_items_go_to_the_logo_slot_and_the_rest_to_the_image_slot() {
        use crate::sig_library::Item;
        let item = |id: &str, kind: &str| Item {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
        };
        let mut items = vec![
            item("a", "signature"),
            item("b", "logo"),
            item("c", "stamp"),
        ];
        for i in 0..10 {
            items.push(item(&format!("l{i}"), "logo"));
        }
        let logos = slot_items(&items, Slot::Logo);
        assert_eq!(logos.len(), LIBRARY_CHOICES);
        assert_eq!(logos[0].id, "b");
        assert!(
            logos.iter().all(|i| i.kind == "logo"),
            "đủ logo thì chỉ có logo"
        );
        let images: Vec<String> = slot_items(&items, Slot::Image)
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(
            images,
            ["a", "c", "b", "l0", "l1", "l2"],
            "ảnh trước, rồi logo"
        );
        let few = vec![item("s", "signature")];
        assert_eq!(
            slot_items(&few, Slot::Logo)[0].id,
            "s",
            "không có logo vẫn chọn được mục khác"
        );
    }

    #[test]
    fn background_presets_round_trip() {
        let t = default_template(None);
        assert_eq!(background_index(&t), 0, "mặc định trong suốt");
        for i in 0..BACKGROUNDS.len() {
            assert_eq!(background_index(&set_background(&t, i)), i);
        }
        let cream = set_background(&t, 3);
        assert_eq!(
            cream["background"],
            json!({"color": "#FFF8E1", "opacity": 1.0})
        );
        assert_eq!(
            background_index(&json!({"background": {"color": "#123456", "opacity": 0.5}})),
            0
        );
        assert_eq!(set_background(&t, 99), t);
    }

    #[test]
    fn check_colour_is_set_from_the_presets() {
        let t = default_template(None);
        assert_eq!(color_index(t["checkColor"].as_str()), 3);
        assert_eq!(set_check_color(&t, 1)["checkColor"], "#1F3A93");
        assert_eq!(set_check_color(&t, 99), t);
    }

    #[test]
    fn default_template_lookup_and_ids() {
        let list = vec![new_entry("a", "A"), new_entry("b", "B")];
        assert_eq!(entry_name(default_template_of(&list, "b").unwrap()), "B");
        assert!(default_template_of(&list, "").is_none());
        assert!(default_template_of(&list, "zzz").is_none());
        let id = fresh_id();
        assert!(id.starts_with('t') && id.len() == 17);
        assert_ne!(id, fresh_id());
    }

    #[test]
    fn line_text_overrides_and_custom_lines_stay_clean() {
        let t = default_template(None);
        assert_eq!(line_text(&t, "signerName"), "");
        let overridden = set_line_text(&t, "signerName", "  Giám đốc hiển thị  ");
        assert_eq!(line_text(&overridden, "signerName"), "Giám đốc hiển thị");
        assert_eq!(overridden["lines"][0]["source"], "signerName");
        assert_eq!(overridden["lines"][0]["enabled"], true);

        let cleared = set_line_text(&overridden, "signerName", "   ");
        assert_eq!(line_text(&cleared, "signerName"), "");
        assert!(cleared["lines"][0].get("text").is_none());

        let with_custom = set_line_text(&t, "custom", "  Phòng Pháp chế  ");
        assert_eq!(line_text(&with_custom, "custom"), "Phòng Pháp chế");
        let updated_custom = set_line_text(&with_custom, "custom", "Ban Giám đốc");
        assert_eq!(
            updated_custom["lines"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["source"] == "custom")
                .count(),
            1,
            "không tạo trùng dòng tùy ý"
        );
        assert_eq!(line_text(&updated_custom, "custom"), "Ban Giám đốc");
        let removed_custom = set_line_text(&updated_custom, "custom", "   ");
        assert!(
            !removed_custom["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["source"] == "custom"),
            "xóa dòng custom rỗng để lõi không từ chối"
        );

        let mut full = default_template(None);
        for i in 0..MAX_TEMPLATE_LINES {
            let mut lines = full["lines"].as_array().unwrap().clone();
            lines.push(json!({"source": "reason", "enabled": true, "text": format!("r{i}")}));
            full["lines"] = Value::Array(lines);
        }
        let n = full["lines"].as_array().unwrap().len();
        assert_eq!(
            set_line_text(&full, "custom", "Extra")["lines"]
                .as_array()
                .unwrap()
                .len(),
            n
        );
    }

    #[test]
    fn save_draft_keeps_cert_fingerprint_and_unix_date_parts_match() {
        let mut entry = new_entry("t1", "Cũ");
        entry["certFingerprint"] = json!("AABBCC");
        assert_eq!(entry_cert_fingerprint(&entry), Some("AABBCC"));
        let saved = save_draft(&entry, &entry_template(&entry), "Mới", "");
        assert_eq!(entry_cert_fingerprint(&saved), Some("AABBCC"));

        // 2026-10-31 01:02:03 UTC == 2026-10-31 08:02:03 UTC+07:00
        let parts = date_parts_from_unix(1_793_408_523, 420);
        assert_eq!(
            (
                parts.year,
                parts.month,
                parts.day,
                parts.hour,
                parts.minute,
                parts.second,
                parts.offset_min
            ),
            (2026, 10, 31, 8, 2, 3, 420)
        );
    }
}
