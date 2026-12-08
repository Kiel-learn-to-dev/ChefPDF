//! Panel kiểm tra chữ ký viết tay (TASKS_RUST R6.27; FEATURES I34): chạy `sign.verify` khi mở, liệt kê
//! từng chữ ký theo mức nghiêm trọng (trạng thái có biểu tượng và chữ, không chỉ màu), người ký, thời
//! điểm ký, mức chữ ký và tóm tắt lý do. Không đổi tài liệu. Logic thuần ở `sign_verify_model.rs`.
//!
//! Chưa có: chi tiết chuỗi chứng thư và thu hồi (mở rộng từng dòng), xuất CSV, cài đặt tin cậy
//! (R6.28 là hộp thoại riêng).

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, Context, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Window, div,
    prelude::*, px, rgba,
};
use serde_json::json;

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::sign_verify_model::{
    Icon, Lang, SigItem, Tone, parse_items, signer_of, sort_by_severity, status_style, summary_of,
};
use crate::viewer::Viewer;

pub struct VerifyDialog {
    ctx: ProcessContext,
    /// None: đang kiểm tra lần đầu.
    items: Option<Vec<SigItem>>,
    error: Option<String>,
    need_scan: bool,
    refresh_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
}

impl EventEmitter<ProcessEvent> for VerifyDialog {}

impl ProcessView for VerifyDialog {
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

/// Chữ biểu tượng của trạng thái (đi kèm chữ trạng thái, không dựa riêng vào màu).
pub(crate) fn icon_glyph(icon: Icon) -> &'static str {
    match icon {
        Icon::Check => "✓",
        Icon::Alert => "!",
        Icon::X => "✕",
        Icon::Help => "?",
        Icon::Minus => "–",
    }
}

/// Màu trạng thái lấy từ token: thành công hoặc cảnh báo.
fn tone_pack(dark: bool, success: bool) -> u32 {
    use chef_theme::{dark as d, light as l};
    use chef_ui::button::pack;
    match (dark, success) {
        (true, true) => pack(d::C_SUCCESS),
        (true, false) => pack(d::C_WARNING),
        (false, true) => pack(l::C_SUCCESS),
        (false, false) => pack(l::C_WARNING),
    }
}

fn lang() -> Lang {
    match chef_ui::i18n::language() {
        chef_ui::i18n::Lang::Vi => Lang::Vi,
        chef_ui::i18n::Lang::En => Lang::En,
    }
}

impl VerifyDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            items: None,
            error: None,
            need_scan: true,
            refresh_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
        }
    }

    /// `sign.verify` trên phiên (hoặc phiên tạm từ file gốc); không đổi tài liệu.
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        self.items = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.verify",
            json!({}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => me.items = Some(sort_by_severity(&parse_items(&ok.data))),
                    Err(JobFail::Cancelled) => me.items = Some(Vec::new()),
                    Err(JobFail::Failed(message)) => {
                        me.items = Some(Vec::new());
                        me.error = Some(t_with("sig.panel.error", &[("message", &message)]));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for VerifyDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_scan {
            self.need_scan = false;
            self.scan(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let lang = lang();

        let mut main = div().flex().flex_col().w_full().gap(px(10.));
        match &self.items {
            None => {
                main = main.child(div().text_size(px(small)).child(t("sig.panel.running")));
            }
            Some(items) if items.is_empty() && self.error.is_none() => {
                main = main
                    .child(
                        div()
                            .text_size(px(chef_theme::shared::TEXT_MD))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("sig.panel.emptyTitle")),
                    )
                    .child(div().text_size(px(small)).child(t("sig.panel.empty")));
            }
            Some(items) => {
                for item in items {
                    let (tone, icon, key) = status_style(item.status);
                    let tone_color = match tone {
                        Tone::Ok => tone_pack(dark, true),
                        Tone::Warn => tone_pack(dark, false),
                        Tone::Bad => colors.danger,
                        Tone::Unknown | Tone::Neutral => colors.muted,
                    };
                    let summary = summary_of(item, lang);
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .p(px(10.))
                        .border_1()
                        .border_color(rgba(colors.border))
                        .rounded(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_color(rgba(tone_color))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child(icon_glyph(icon)),
                                )
                                .child(
                                    div()
                                        .text_color(rgba(tone_color))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(t(key)),
                                )
                                .child(div().child(signer_of(item).to_string())),
                        );
                    let when = item
                        .signed_at
                        .clone()
                        .unwrap_or_else(|| t("sig.panel.noTime"));
                    card = card.child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(format!("{}: {}", t("sig.panel.signingTime"), when)),
                    );
                    if !summary.is_empty() {
                        card = card.child(div().text_size(px(small)).child(summary));
                    }
                    main = main.child(card);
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
        let on_refresh = entity;
        main = main.child(
            div().flex().child(
                Button::new("verify-refresh", self.refresh_focus.clone())
                    .label(t("sig.panel.refresh"))
                    .variant(Variant::Ghost)
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running)
                    .on_click(move |_, _, cx| {
                        on_refresh.update(cx, |me, cx| me.scan(cx));
                    }),
            ),
        );
        let dialog = TaskDialog::new("verify-dialog", t("opDialog.sign_verify.title"), dark)
            .icon("icons/shield-check.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .child(main)
            .run_label(t("sig.panel.refresh"))
            .can_run(!self.runner.running)
            .tab_order(vec![self.refresh_focus.clone()]);
        wire(dialog, self, cx, |me, cx| me.scan(cx))
    }
}

/// Mở panel kiểm tra chữ ký. Chỉ `Custom::VerifyPanel` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::VerifyPanel {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| VerifyDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "opDialog.sign_verify.title",
            "sig.panel.running",
            "sig.panel.emptyTitle",
            "sig.panel.empty",
            "sig.panel.error",
            "sig.panel.refresh",
            "sig.panel.noTime",
            "sig.panel.signingTime",
        ]
        .iter()
        .map(|k| k.to_string())
        .collect();
        for status in [
            crate::sign_verify_model::SigStatus::Valid,
            crate::sign_verify_model::SigStatus::ValidWithWarnings,
            crate::sign_verify_model::SigStatus::Invalid,
            crate::sign_verify_model::SigStatus::Unknown,
            crate::sign_verify_model::SigStatus::Unsigned,
        ] {
            keys.push(status_style(status).2.to_string());
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn every_status_has_a_distinct_glyph_so_colour_is_not_the_only_signal() {
        use crate::sign_verify_model::SigStatus::*;
        let glyphs: std::collections::BTreeSet<_> =
            [Valid, ValidWithWarnings, Invalid, Unknown, Unsigned]
                .iter()
                .map(|s| icon_glyph(status_style(*s).1))
                .collect();
        assert_eq!(glyphs.len(), 5);
    }
}
