//! Nhiều người ký (TASKS_RUST R6.23, FEATURES I30): đọc danh sách ô ký của `sign.listFields`, chọn ô
//! trống cụ thể để ký vào, và tìm chỗ cho ô ký trống mới không đè lên ô đã có. Logic thuần.

use serde_json::Value;

/// Khoảng cách dọc giữa hai ô ký trống xếp chồng (pt).
const STACK_GAP_PT: f64 = 8.0;

/// Một ô ký của tài liệu, theo thứ tự trong cây trường của file.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRow {
    pub name: String,
    /// Người cần ký (tooltip `/TU` của ô), nếu có.
    pub label: Option<String>,
    /// Trang tính từ 0.
    pub page: u64,
    pub rect: [f64; 4],
    pub signed: bool,
}

/// Các ô ký có vị trí trên trang. Ô không gắn trang hoặc không có hình chữ nhật bị bỏ: không ký vào
/// được và không hiện được.
pub fn field_rows(data: &Value) -> Vec<FieldRow> {
    let Some(fields) = data.get("fields").and_then(Value::as_array) else {
        return Vec::new();
    };
    fields
        .iter()
        .filter_map(|f| {
            let rect = f.get("rect")?.as_array()?;
            if rect.len() != 4 {
                return None;
            }
            let mut r = [0.0; 4];
            for (slot, v) in r.iter_mut().zip(rect) {
                *slot = v.as_f64()?;
            }
            Some(FieldRow {
                name: f.get("fieldName")?.as_str()?.to_string(),
                label: f
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                page: f.get("page")?.as_u64()?,
                rect: r,
                signed: f.get("signed")?.as_bool()?,
            })
        })
        .collect()
}

/// Các ô còn trống, theo thứ tự trong file.
pub fn empty_rows(rows: &[FieldRow]) -> Vec<&FieldRow> {
    rows.iter().filter(|r| !r.signed).collect()
}

/// Tên hiện cho một ô: người cần ký nếu có, không thì tên ô; kèm số trang (từ 1).
pub fn row_title(row: &FieldRow, page_word: &str) -> String {
    let who = row.label.as_deref().unwrap_or(&row.name);
    format!("{who} · {page_word} {}", row.page + 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickError {
    /// Tài liệu không còn ô trống nào.
    NoneEmpty,
    /// Ô đã chọn đã được ký hoặc không còn trong tài liệu.
    Gone,
}

/// Tên ô sẽ ký vào. Có ô đã chọn thì chỉ ký vào đúng ô đó (đã ký hoặc mất thì báo, không chuyển sang
/// ô khác); chưa chọn thì lấy ô trống đầu tiên.
pub fn pick_field(rows: &[FieldRow], wanted: Option<&str>) -> Result<String, PickError> {
    match wanted {
        Some(name) => rows
            .iter()
            .find(|r| r.name == name && !r.signed)
            .map(|r| r.name.clone())
            .ok_or(PickError::Gone),
        None => empty_rows(rows)
            .first()
            .map(|r| r.name.clone())
            .ok_or(PickError::NoneEmpty),
    }
}

fn overlaps(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Chỗ cho ô ký trống mới trên `page`: bắt đầu ở `base`, đè lên ô đã có thì dời lên trên từng nấc
/// (chiều cao ô cộng khoảng cách) cho đến khi trống. Hết chỗ dưới mép trên `page_height` thì giữ `base`.
pub fn stacked_rect(base: [f64; 4], page: u64, rows: &[FieldRow], page_height: f64) -> [f64; 4] {
    let step = (base[3] - base[1]) + STACK_GAP_PT;
    let mut rect = base;
    while rows
        .iter()
        .any(|r| r.page == page && overlaps(&rect, &r.rect))
    {
        rect[1] += step;
        rect[3] += step;
        if rect[3] > page_height {
            return base;
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({"fields": [
            {"fieldName": "Signature1", "page": 0, "rect": [10.0, 10.0, 90.0, 40.0], "signed": true, "label": null},
            {"fieldName": "Signature2", "page": 1, "rect": [10.0, 20.0, 110.0, 70.0], "signed": false, "label": "Giám đốc"},
            {"fieldName": "Signature3", "page": 1, "rect": [10.0, 90.0, 110.0, 140.0], "signed": false, "label": "  "},
            {"fieldName": "Hidden", "page": 0, "rect": null, "signed": false},
        ]})
    }

    #[test]
    fn rows_keep_file_order_and_skip_fields_without_a_box() {
        let rows = field_rows(&sample());
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Signature1", "Signature2", "Signature3"]);
        assert_eq!(rows[1].label.as_deref(), Some("Giám đốc"));
        assert_eq!(
            rows[2].label, None,
            "nhãn toàn khoảng trắng coi như không có"
        );
        assert_eq!(rows[1].rect, [10.0, 20.0, 110.0, 70.0]);
        assert!(field_rows(&json!({})).is_empty());
        let empties: Vec<_> = empty_rows(&rows).iter().map(|r| r.name.clone()).collect();
        assert_eq!(empties, ["Signature2", "Signature3"]);
    }

    #[test]
    fn title_prefers_the_signer_then_the_field_name() {
        let rows = field_rows(&sample());
        assert_eq!(row_title(&rows[1], "trang"), "Giám đốc · trang 2");
        assert_eq!(row_title(&rows[2], "page"), "Signature3 · page 2");
    }

    #[test]
    fn a_chosen_field_is_signed_exactly_or_refused() {
        let rows = field_rows(&sample());
        assert_eq!(
            pick_field(&rows, Some("Signature3")),
            Ok("Signature3".into())
        );
        assert_eq!(pick_field(&rows, None), Ok("Signature2".into()));
        assert_eq!(
            pick_field(&rows, Some("Signature1")),
            Err(PickError::Gone),
            "ô đã ký không được ký đè"
        );
        assert_eq!(pick_field(&rows, Some("Missing")), Err(PickError::Gone));
        let all_signed: Vec<_> = rows.into_iter().filter(|r| r.signed).collect();
        assert_eq!(pick_field(&all_signed, None), Err(PickError::NoneEmpty));
    }

    #[test]
    fn new_empty_fields_stack_upward_instead_of_overlapping() {
        let base = [36.0, 36.0, 216.0, 96.0];
        assert_eq!(stacked_rect(base, 0, &[], 842.0), base);
        let first = FieldRow {
            name: "Signature1".into(),
            label: None,
            page: 0,
            rect: base,
            signed: false,
        };
        let second = stacked_rect(base, 0, std::slice::from_ref(&first), 842.0);
        assert_eq!(second, [36.0, 104.0, 216.0, 164.0]);
        let both = [
            first.clone(),
            FieldRow {
                rect: second,
                ..first.clone()
            },
        ];
        assert_eq!(stacked_rect(base, 0, &both, 842.0)[1], 172.0);
        assert_eq!(
            stacked_rect(base, 1, &both, 842.0),
            base,
            "trang khác không ảnh hưởng"
        );
        assert_eq!(
            stacked_rect(base, 0, &both, 150.0),
            base,
            "hết chỗ thì giữ vị trí gốc"
        );
    }
}
