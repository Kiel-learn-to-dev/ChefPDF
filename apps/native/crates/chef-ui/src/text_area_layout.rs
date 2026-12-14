//! Tính toán thuần cho ô nhập nhiều dòng (`TextArea`, R7.04): dòng cứng (`\n`), vị trí trong dòng, hộp tô
//! vùng chọn trải nhiều hàng. Vị trí là byte UTF-8 như `TextBuffer`.

/// Byte bắt đầu của từng dòng cứng (dòng đầu luôn bắt đầu ở 0).
pub fn hard_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

/// Dòng cứng chứa `offset` và vị trí trong dòng đó.
pub fn locate(starts: &[usize], offset: usize) -> (usize, usize) {
    let line = starts.partition_point(|&s| s <= offset).saturating_sub(1);
    (line, offset - starts[line])
}

/// Khoảng byte của dòng cứng chứa `offset` (không gồm `\n`).
pub fn hard_line_range(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    (start, end)
}

/// Hộp tô vùng chọn từ điểm `start` đến điểm `end` (gốc là góc trên trái mỗi hàng, `y` tăng dần), trong ô
/// rộng `width`, mỗi hàng cao `line_height`. Trả `[trái, trên, phải, dưới]`.
pub fn selection_rects(
    start: (f32, f32),
    end: (f32, f32),
    width: f32,
    line_height: f32,
) -> Vec<[f32; 4]> {
    let ((x1, y1), (x2, y2)) = if (end.1, end.0) < (start.1, start.0) {
        (end, start)
    } else {
        (start, end)
    };
    if (y1 - y2).abs() < 0.5 {
        if (x2 - x1).abs() < f32::EPSILON {
            return Vec::new();
        }
        return vec![[x1, y1, x2, y1 + line_height]];
    }
    let mut rects = vec![[x1, y1, width.max(x1), y1 + line_height]];
    if y2 - (y1 + line_height) > 0.5 {
        rects.push([0.0, y1 + line_height, width, y2]);
    }
    if x2 > 0.0 {
        rects.push([0.0, y2, x2, y2 + line_height]);
    }
    rects
}

/// Chuẩn hóa chữ dán vào ô nhiều dòng: `\r\n` và `\r` thành `\n`.
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_lines_and_locating_an_offset() {
        let text = "Bên A\nBên B\n";
        let starts = hard_line_starts(text);
        assert_eq!(starts, vec![0, 7, 14], "\"Bên A\" is 6 bytes in UTF-8");
        assert_eq!(locate(&starts, 0), (0, 0));
        assert_eq!(locate(&starts, 6), (0, 6), "end of the first line");
        assert_eq!(locate(&starts, 7), (1, 0));
        assert_eq!(locate(&starts, 14), (2, 0), "after the last newline");
        assert_eq!(hard_line_range(text, 9), (7, 13));
        assert_eq!(hard_line_range("một dòng", 4), (0, "một dòng".len()));
        assert_eq!(
            hard_line_range("một\ndòng", 3),
            (0, "một".len()),
            "an offset inside a character falls back to its start"
        );
    }

    #[test]
    fn selection_on_one_row_is_one_box() {
        assert_eq!(
            selection_rects((10.0, 0.0), (40.0, 0.0), 200.0, 16.0),
            vec![[10.0, 0.0, 40.0, 16.0]]
        );
        assert!(selection_rects((10.0, 0.0), (10.0, 0.0), 200.0, 16.0).is_empty());
    }

    #[test]
    fn selection_across_rows_is_head_body_tail_in_either_direction() {
        let forward = selection_rects((30.0, 0.0), (20.0, 48.0), 200.0, 16.0);
        assert_eq!(
            forward,
            vec![
                [30.0, 0.0, 200.0, 16.0],
                [0.0, 16.0, 200.0, 48.0],
                [0.0, 48.0, 20.0, 64.0]
            ]
        );
        assert_eq!(
            selection_rects((20.0, 48.0), (30.0, 0.0), 200.0, 16.0),
            forward
        );
        let two_rows = selection_rects((30.0, 0.0), (20.0, 16.0), 200.0, 16.0);
        assert_eq!(two_rows.len(), 2, "no body between adjacent rows");
    }

    #[test]
    fn pasted_newlines_are_normalized() {
        assert_eq!(normalize_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
    }
}
