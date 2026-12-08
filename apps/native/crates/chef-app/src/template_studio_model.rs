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
    fn default_template_lookup_and_ids() {
        let list = vec![new_entry("a", "A"), new_entry("b", "B")];
        assert_eq!(entry_name(default_template_of(&list, "b").unwrap()), "B");
        assert!(default_template_of(&list, "").is_none());
        assert!(default_template_of(&list, "zzz").is_none());
        let id = fresh_id();
        assert!(id.starts_with('t') && id.len() == 17);
        assert_ne!(id, fresh_id());
    }
}
