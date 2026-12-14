//! Con trỏ nhấp nháy của ô nhập (R7.03, như `tedit-blink` của bản Electron: 1 s một chu kỳ, nửa hiện nửa ẩn).
//!
//! Chỉ ô nhập bật nhấp nháy mới dùng (khung sửa chữ trên trang); các ô khác giữ con trỏ đứng yên để app
//! không thức dậy theo hẹn giờ khi rảnh. Mỗi lần gõ hay di con trỏ thì con trỏ hiện lại ngay và chu kỳ
//! bắt đầu lại, như ô nhập của hệ điều hành.

use std::time::Duration;

/// Nửa chu kỳ: thời gian hiện, rồi thời gian ẩn.
pub const HALF_PERIOD: Duration = Duration::from_millis(500);

/// Con trỏ có hiện ở thời điểm `elapsed` kể từ lần gõ hay di con trỏ cuối không.
pub fn visible(elapsed: Duration) -> bool {
    (elapsed.as_millis() / HALF_PERIOD.as_millis()).is_multiple_of(2)
}

/// Thời gian đến lần đổi trạng thái kế tiếp (để hẹn một lần vẽ lại, không vẽ mỗi khung hình).
pub fn until_next_flip(elapsed: Duration) -> Duration {
    let half = HALF_PERIOD.as_millis();
    let into = elapsed.as_millis() % half;
    Duration::from_millis((half - into) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_shows_first_then_hides_then_shows_again() {
        assert!(
            visible(Duration::ZERO),
            "a keystroke shows the caret at once"
        );
        assert!(visible(Duration::from_millis(499)));
        assert!(!visible(Duration::from_millis(500)));
        assert!(!visible(Duration::from_millis(999)));
        assert!(visible(Duration::from_millis(1000)));
    }

    #[test]
    fn next_flip_is_at_the_half_period_boundary() {
        assert_eq!(until_next_flip(Duration::ZERO), HALF_PERIOD);
        assert_eq!(
            until_next_flip(Duration::from_millis(120)),
            Duration::from_millis(380)
        );
        assert_eq!(
            until_next_flip(Duration::from_millis(1499)),
            Duration::from_millis(1)
        );
    }
}
