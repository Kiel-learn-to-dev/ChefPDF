//! Hộp thoại "Chứng thư & token" viết tay (TASKS_RUST R6.01, R6.03; FEATURES I1, I3): phần đã làm là
//! danh sách chứng thư trong kho cá nhân của Windows (`sign.listStoreCertificates`) kèm nhắc hết hạn
//! (còn ≤ 30 ngày: cảnh báo; đã hết hạn: màu đỏ) và đánh dấu chứng thư không có khóa riêng.
//!
//! Chưa có: file `.pfx`/`.p12` (R6.02), USB token và driver (R6.04, R6.05), chẩn đoán (R6.06). Logic
//! thuần ở `cert_model.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, Context, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Window, div,
    prelude::*, px, rgba,
};
use serde_json::json;

use crate::cert_model::{Expiry, StoreRow, store_rows};
use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::viewer::Viewer;

pub struct CertsDialog {
    ctx: ProcessContext,
    /// None: đang đọc lần đầu.
    rows: Option<Vec<StoreRow>>,
    error: Option<String>,
    need_scan: bool,
    refresh_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
}

impl EventEmitter<ProcessEvent> for CertsDialog {}

impl ProcessView for CertsDialog {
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

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Dòng nhắc hạn của một chứng thư; None khi còn hạn dài hoặc không đọc được hạn.
pub(crate) fn expiry_note(row: &StoreRow) -> Option<String> {
    match (row.expiry, row.days_left) {
        (Expiry::Expired, Some(days)) => Some(t_with(
            "certs.card.expiredDays",
            &[("days", &(-days).to_string())],
        )),
        (Expiry::Soon, Some(days)) => Some(t_with(
            "certs.card.daysLeft",
            &[("days", &days.max(0).to_string())],
        )),
        _ => None,
    }
}

impl CertsDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            rows: None,
            error: None,
            need_scan: true,
            refresh_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
        }
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        self.rows = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.listStoreCertificates",
            json!({"store": "MY"}),
            |me, outcome, cx| {
                match outcome {
                    // Ngày hiển thị theo UTC (chưa có múi giờ cục bộ): lệch tối đa một ngày ở mép.
                    Ok(ok) => me.rows = Some(store_rows(&ok.data, now_secs(), 0)),
                    Err(JobFail::Cancelled) => me.rows = Some(Vec::new()),
                    Err(JobFail::Failed(message)) => {
                        me.rows = Some(Vec::new());
                        me.error = Some(t_with("certs.storeError", &[("message", &message)]));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for CertsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_scan {
            self.need_scan = false;
            self.scan(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let warn = {
            use chef_theme::{dark as d, light as l};
            use chef_ui::button::pack;
            if dark {
                pack(d::C_WARNING)
            } else {
                pack(l::C_WARNING)
            }
        };

        let mut main = div().flex().flex_col().w_full().gap(px(10.));
        main = main.child(
            div()
                .text_size(px(chef_theme::shared::TEXT_MD))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(t("certs.storeTitle")),
        );
        match &self.rows {
            None => {
                main = main.child(div().text_size(px(small)).child(t("certs.storeLoading")));
            }
            Some(rows) if rows.is_empty() && self.error.is_none() => {
                main = main.child(div().text_size(px(small)).child(t("certs.storeEmpty")));
            }
            Some(rows) => {
                for row in rows {
                    let note_color = if row.expiry == Expiry::Expired {
                        colors.danger
                    } else {
                        warn
                    };
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p(px(10.))
                        .border_1()
                        .border_color(rgba(if row.expiry == Expiry::Expired {
                            colors.danger
                        } else {
                            colors.border
                        }))
                        .rounded(px(8.))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(row.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(format!(
                                    "{}: {} · {}: {}",
                                    t("certs.card.issuer"),
                                    row.issuer,
                                    t("certs.card.validTo"),
                                    row.valid_to
                                )),
                        );
                    if let Some(note) = expiry_note(row) {
                        let text = match row.expiry {
                            Expiry::Expired => {
                                format!("✕ {} · {}", note, t("certs.expiry.expired"))
                            }
                            _ => format!("! {} · {}", note, t("certs.expiry.soon")),
                        };
                        card = card.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(note_color))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(text),
                        );
                    }
                    if !row.has_private_key {
                        card = card.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(t("certs.noPrivateKey")),
                        );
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
        main = main.child(
            div().flex().child(
                Button::new("certs-refresh", self.refresh_focus.clone())
                    .label(t("certs.refresh"))
                    .variant(Variant::Ghost)
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |me, cx| me.scan(cx));
                    }),
            ),
        );
        let dialog = TaskDialog::new("certs-dialog", t("certs.title"), dark)
            .icon("icons/key-round.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("certs.description"))
            .child(main)
            .run_label(t("certs.refresh"))
            .can_run(!self.runner.running)
            .tab_order(vec![self.refresh_focus.clone()]);
        wire(dialog, self, cx, |me, cx| me.scan(cx))
    }
}

/// Mở hộp thoại chứng thư. Chỉ `Custom::Certs` do module này xử lý; mã khác rơi về hộp thoại schema.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Certs {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| CertsDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "certs.title",
            "certs.description",
            "certs.storeTitle",
            "certs.storeLoading",
            "certs.storeEmpty",
            "certs.storeError",
            "certs.noPrivateKey",
            "certs.refresh",
            "certs.card.issuer",
            "certs.card.validTo",
            "certs.card.daysLeft",
            "certs.card.expiredDays",
            "certs.expiry.soon",
            "certs.expiry.expired",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn expiry_note_only_for_expired_or_soon() {
        let row = |expiry, days_left| StoreRow {
            title: "A".into(),
            issuer: "B".into(),
            valid_to: "01/01/2027".into(),
            expiry,
            days_left,
            has_private_key: true,
        };
        assert!(expiry_note(&row(Expiry::None, Some(400))).is_none());
        assert!(
            expiry_note(&row(Expiry::Expired, Some(-3)))
                .unwrap()
                .contains('3')
        );
        assert!(
            expiry_note(&row(Expiry::Soon, Some(12)))
                .unwrap()
                .contains("12")
        );
        assert!(expiry_note(&row(Expiry::Soon, None)).is_none());
    }
}
