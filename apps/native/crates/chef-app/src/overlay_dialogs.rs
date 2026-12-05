//! Hộp thoại viết tay (khung chờ code; xem `custom_dialogs.rs`).

use gpui::{AnyView, Context, FocusHandle, Subscription, Window};

use crate::custom_dialogs::Custom;
use crate::process::ProcessContext;
use crate::viewer::Viewer;

/// Mở hộp thoại `kind`. `None`: chưa có, viewer rơi về hộp thoại sinh từ schema nếu có.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    crate::header_footer::open(kind, ctx, return_to, window, cx)
}
