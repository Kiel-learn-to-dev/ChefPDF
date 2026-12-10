//! Hộp thoại "Kiểm tra trước khi gửi" viết tay (TASKS_RUST R5.48; FEATURES J5): chạy
//! `preflight.check` khi mở, liệt kê từng mục (đạt, cảnh báo, cần sửa), chọn giới hạn dung lượng,
//! nút "Sửa" chạy thao tác sửa qua `ApplyRevision` (có hoàn tác). Kiểm tra không đổi tài liệu.
//! Logic thuần ở `preflight_model.rs`.
//!
//! Khác Electron: sau khi sửa, hộp thoại đóng (revision mới được áp); bấm mở lại để kiểm lại. Mục
//! cần mở hộp thoại khác (nén, mật khẩu, soi file) chỉ hiện gợi ý.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::i18n::{self, t, t_with};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, Context, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Window, div,
    prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::preflight_model::{
    CheckItem, FixAction, SIZE_LIMITS_MB, Status, attention_items, count_by_status, fix_action_of,
    max_bytes_of, read_checklist,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::viewer::Viewer;

/// Số phần tử tối đa của một mục chi tiết.
const DETAIL_SHOWN: usize = 5;

pub struct PreflightDialog {
    ctx: ProcessContext,
    /// None: đang kiểm lần đầu.
    items: Option<Vec<CheckItem>>,
    limit_mb: u32,
    error: Option<String>,
    need_check: bool,
    limit_focus: Vec<FocusHandle>,
    /// Một tiêu điểm cho nút Sửa của mỗi mục (theo thứ tự hiển thị).
    fix_focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for PreflightDialog {}

impl ProcessView for PreflightDialog {
    fn runner(&self) -> &Runner {
        &self.runner
    }

    fn runner_mut(&mut self) -> &mut Runner {
        &mut self.runner
    }

    fn context(&self) -> &ProcessContext {
        &self.ctx
    }
}

fn status_key(s: Status) -> &'static str {
    match s {
        Status::Ok => "preflight.status.ok",
        Status::Warn => "preflight.status.warn",
        Status::Fail => "preflight.status.fail",
    }
}

fn detail_label(key: &str) -> String {
    let full = format!("preflight.detail.{key}");
    let text = t(&full);
    if text == full { key.to_string() } else { text }
}

/// Một dòng số liệu của mục: `Tên: giá trị · ...` (port `DetailLine`).
pub fn detail_line(detail: &Value) -> String {
    let Some(map) = detail.as_object() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for (key, value) in map {
        let shown = match value {
            Value::Number(n) => n.to_string(),
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Array(a) if !a.is_empty() => {
                let head = a
                    .iter()
                    .take(DETAIL_SHOWN)
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => t("preflight.detail.item"),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                if a.len() > DETAIL_SHOWN {
                    format!("{head} …")
                } else {
                    head
                }
            }
            _ => continue,
        };
        parts.push(format!("{}: {shown}", detail_label(key)));
    }
    parts.join(" · ")
}

impl PreflightDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            items: None,
            limit_mb: 0,
            error: None,
            need_check: true,
            limit_focus: SIZE_LIMITS_MB.iter().map(|_| cx.focus_handle()).collect(),
            fix_focus: Vec::new(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        }
    }

    /// `preflight.check` trên phiên (hoặc phiên tạm từ file gốc); không đổi tài liệu.
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        let params = match max_bytes_of(self.limit_mb) {
            Some(bytes) => json!({ "maxBytes": bytes }),
            None => json!({}),
        };
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "preflight.check",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let list = read_checklist(&ok.data);
                        me.fix_focus = list.iter().map(|_| cx.focus_handle()).collect();
                        me.items = Some(list);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
                        me.items = Some(Vec::new());
                        me.error = Some(message);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn set_limit(&mut self, mb: u32, cx: &mut Context<Self>) {
        if self.runner.running || self.limit_mb == mb {
            return;
        }
        self.limit_mb = mb;
        self.check(cx);
    }

    fn fix(&mut self, action: FixAction, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        match action {
            FixAction::Run { op_id, params } => {
                cx.emit(ProcessEvent::ApplyRevision { op_id, params });
            }
            FixAction::Dialog(name) => {
                if let Some(kind) = dialog_custom(name) {
                    cx.emit(ProcessEvent::OpenCustom(kind));
                }
            }
            FixAction::None | FixAction::Hint => {}
        }
    }
}

/// Tên hộp thoại mà `fix_action_of` trả về, đổi sang hộp thoại viết tay tương ứng.
fn dialog_custom(name: &str) -> Option<Custom> {
    Some(match name {
        "compress" => Custom::Compress,
        "security" => Custom::Security,
        "inspect" => Custom::Inspect,
        _ => return None,
    })
}

impl Render for PreflightDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_check {
            self.need_check = false;
            self.check(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let english = i18n::language() == i18n::Lang::En;

        let mut main = div().flex().flex_col().w_full().gap(px(12.));

        let mut limits = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().text_size(px(small)).child(t("preflight.limit")));
        for (index, mb) in SIZE_LIMITS_MB.iter().copied().enumerate() {
            let on = entity.clone();
            let label = if mb == 0 {
                t("preflight.noLimit")
            } else {
                t_with("preflight.limitMb", &[("mb", &mb.to_string())])
            };
            limits = limits.child(
                Button::new(
                    format!("preflight-limit-{mb}"),
                    self.limit_focus[index].clone(),
                )
                .label(label)
                .variant(if self.limit_mb == mb {
                    Variant::Primary
                } else {
                    Variant::Ghost
                })
                .size(Size::Sm)
                .dark(dark)
                .disabled(self.runner.running)
                .on_click(move |_, _, cx| on.update(cx, |me, cx| me.set_limit(mb, cx))),
            );
        }
        main = main.child(limits);

        let mut order: Vec<FocusHandle> = self.limit_focus.clone();
        match &self.items {
            None => {
                main = main.child(div().text_size(px(small)).child(t("preflight.running")));
            }
            Some(items) => {
                let [ok, warn, fail] = count_by_status(items);
                main = main.child(div().text_size(px(small)).child(t_with(
                    "preflight.summary",
                    &[
                        ("ok", &ok.to_string()),
                        ("warn", &warn.to_string()),
                        ("fail", &fail.to_string()),
                    ],
                )));
                for (index, item) in attention_items(items).iter().enumerate() {
                    let action = fix_action_of(item);
                    let runnable = matches!(action, FixAction::Run { .. })
                        || matches!(&action, FixAction::Dialog(n) if dialog_custom(n).is_some());
                    let hint = item.status != Status::Ok && !runnable;
                    let tone = match item.status {
                        Status::Ok => rgba(colors.muted),
                        _ => rgba(colors.danger),
                    };
                    let title = if english {
                        item.title_en.clone()
                    } else {
                        item.title_vi.clone()
                    };
                    let detail = detail_line(&item.detail);
                    let mut body = div().flex().flex_col().gap(px(2.)).flex_1().child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(small))
                                    .text_color(tone)
                                    .child(t(status_key(item.status))),
                            )
                            .child(div().text_size(px(small)).child(title)),
                    );
                    if !detail.is_empty() {
                        body = body.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(detail),
                        );
                    }
                    if hint {
                        body = body.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(t("preflight.manual")),
                        );
                    }
                    let mut row = div().flex().items_start().gap(px(10.)).child(body);
                    if item.status != Status::Ok && runnable {
                        let focus = self.fix_focus[index].clone();
                        order.push(focus.clone());
                        let on = entity.clone();
                        row = row.child(
                            Button::new(format!("preflight-fix-{}", item.id), focus)
                                .label(t("preflight.fix"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(self.runner.running)
                                .on_click(move |_, _, cx| {
                                    let action = action.clone();
                                    on.update(cx, |me, cx| me.fix(action, cx));
                                }),
                        );
                    }
                    main = main.child(row);
                }
            }
        }
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        let dialog = TaskDialog::new("preflight-dialog", t("preflight.title"), dark)
            .icon("icons/scan-search.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("preflight.description"))
            .child(main)
            .run_label(t("preflight.run"))
            .can_run(!self.runner.running)
            .tab_order(order);
        wire(dialog, self, cx, Self::check)
    }
}

/// Mở hộp thoại kiểm tra trước khi gửi. Chỉ `Custom::Preflight` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Preflight {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| PreflightDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "title",
            "description",
            "running",
            "run",
            "limit",
            "noLimit",
            "limitMb",
            "summary",
            "fix",
            "manual",
        ]
        .iter()
        .map(|k| format!("preflight.{k}"))
        .collect();
        for s in [Status::Ok, Status::Warn, Status::Fail] {
            keys.push(status_key(s).into());
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn detail_line_formats_numbers_strings_and_lists() {
        let line = detail_line(
            &json!({"pages": 3, "fonts": ["A","B","C","D","E","F"], "empty": [], "s": ""}),
        );
        assert!(line.contains(": 3"), "{line}");
        assert!(line.contains("A, B, C, D, E …"), "{line}");
        assert!(!line.contains("empty") && !line.contains("s:"), "{line}");
        assert_eq!(detail_line(&json!([1])), "");
    }
}
