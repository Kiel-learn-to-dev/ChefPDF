//! Hộp thoại "Chứng thư & token" viết tay (TASKS_RUST R6.01, R6.03; FEATURES I1, I3): phần đã làm là
//! danh sách chứng thư trong kho cá nhân của Windows (`sign.listStoreCertificates`) kèm nhắc hết hạn
//! (còn ≤ 30 ngày: cảnh báo; đã hết hạn: màu đỏ) và đánh dấu chứng thư không có khóa riêng.
//!
//! Phần file `.pfx`/`.p12` (R6.02) cũng ở đây. Chưa có: USB token (R6.04). Chẩn đoán token và quét
//! driver (R6.05, R6.06) ở hộp thoại riêng `diagnose.rs`. Logic thuần ở `cert_model.rs`.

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

use chef_ui::form::TextField;
use chef_ui::text_input::TextInput;
use gpui::{Entity, Focusable};

use crate::cert_model::{
    CertCard, Expiry, IdentityKey, StoreRow, card_value, cert_card, store_rows,
};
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
    /// Phần file `.pfx`/`.p12` (R6.02, R6.03): chọn file, mật khẩu (ẩn), đọc thẻ chứng thư.
    pfx_path: Option<String>,
    password: Entity<TextInput>,
    card: Option<CertCard>,
    card_error: Option<String>,
    pick_focus: FocusHandle,
    read_focus: FocusHandle,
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

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Dòng nhắc hạn của một chứng thư; None khi còn hạn dài hoặc không đọc được hạn.
pub(crate) fn expiry_note(row: &StoreRow) -> Option<String> {
    expiry_text(row.expiry, row.days_left)
}

/// Như [`expiry_note`] cho mức hạn và số ngày còn lại bất kỳ (cả thẻ chứng thư `.pfx`).
pub(crate) fn expiry_text(expiry: Expiry, days_left: Option<i64>) -> Option<String> {
    match (expiry, days_left) {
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

/// Khóa i18n của nhãn một dòng định danh.
fn identity_key(key: IdentityKey) -> &'static str {
    match key {
        IdentityKey::PersonName => "certs.identity.personName",
        IdentityKey::Organization => "certs.identity.organization",
        IdentityKey::TaxCode => "certs.identity.taxCode",
        IdentityKey::CitizenId => "certs.identity.citizenId",
        IdentityKey::BudgetCode => "certs.identity.budgetCode",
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
            pfx_path: None,
            password: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("certs.password"));
                input.set_secure(true, cx);
                input
            }),
            card: None,
            card_error: None,
            pick_focus: cx.focus_handle(),
            read_focus: cx.focus_handle(),
        }
    }

    fn pick_pfx(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_pfx(self.ctx.initial_dir.as_deref()) {
            self.pfx_path = Some(path.display().to_string());
            self.card = None;
            self.card_error = None;
            cx.notify();
        }
    }

    /// `sign.certInfo` trên file đã chọn. Mật khẩu chỉ đi vào tham số của lần gọi này, không lưu và
    /// không ghi nhật ký; ô nhập được xóa sau khi gửi.
    fn read_pfx(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.pfx_path.clone() else {
            return;
        };
        if self.runner.running {
            return;
        }
        let password = self.password.read(cx).text().to_string();
        self.password.update(cx, |input, cx| input.set_text("", cx));
        self.card = None;
        self.card_error = None;
        let ctx = self.ctx.clone();
        let mut params = json!({"pfxPath": path});
        if !password.is_empty() {
            params["password"] = json!(password);
        }
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.certInfo",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => me.card = Some(cert_card(&ok.data, 0)),
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.card_error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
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
                .child(t("certs.sectionFile")),
        );
        let pick_entity = entity.clone();
        let read_entity = entity.clone();
        let has_file = self.pfx_path.is_some();
        main = main
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Button::new("certs-pick", self.pick_focus.clone())
                            .label(t("certs.pickPfx"))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                pick_entity.update(cx, |me, cx| me.pick_pfx(cx));
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(self.pfx_path.clone().unwrap_or_else(|| t("certs.noFile"))),
                    ),
            )
            .child(
                TextField::new("certs-password", t("certs.password"), self.password.clone())
                    .dark(dark),
            )
            .child(
                div().flex().child(
                    Button::new("certs-read", self.read_focus.clone())
                        .label(t("certs.read"))
                        .variant(Variant::Primary)
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(!has_file || self.runner.running)
                        .on_click(move |_, _, cx| {
                            read_entity.update(cx, |me, cx| me.read_pfx(cx));
                        }),
                ),
            );
        if let Some(card) = self.card.clone() {
            let expired = card.expiry == Expiry::Expired;
            let mut box_ = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(10.))
                .border_1()
                .border_color(rgba(if expired {
                    colors.danger
                } else {
                    colors.border
                }))
                .rounded(px(8.))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(card.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(format!(
                            "{}: {} · {}: {} · {}: {}",
                            t("certs.card.issuer"),
                            card.issuer,
                            t("certs.card.validFrom"),
                            card.valid_from,
                            t("certs.card.validTo"),
                            card.valid_to
                        )),
                );
            if let Some(note) = expiry_text(card.expiry, Some(card.days_left)) {
                let (glyph, tail, color) = if expired {
                    ("✕", t("certs.expiry.expired"), colors.danger)
                } else {
                    ("!", t("certs.expiry.soon"), warn)
                };
                box_ = box_.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(color))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(format!("{glyph} {note} · {tail}")),
                );
            }
            if card.identity.is_empty() {
                box_ = box_.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("certs.card.noIdentity")),
                );
            }
            for line in &card.identity {
                box_ = box_.child(div().text_size(px(small)).child(format!(
                    "{}: {}",
                    t(identity_key(line.key)),
                    line.value
                )));
            }
            box_ = box_.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(format!(
                        "{}: {} · {}: {}",
                        t("certs.card.serial"),
                        card.serial,
                        t("certs.card.fingerprint"),
                        card.fingerprint_short
                    )),
            );
            chef_ui::a11y::register(chef_ui::a11y::Registered {
                id: "certs-pfx-card".into(),
                role: "status",
                name: card.title.clone(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(card_value(&card)),
                bounds: None,
            });
            main = main.child(box_);
        }
        if let Some(message) = self.card_error.clone() {
            chef_ui::a11y::register(chef_ui::a11y::Registered {
                id: "certs-pfx-error".into(),
                role: "alert",
                name: message.clone(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(message.clone()),
                bounds: None,
            });
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }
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
            .tab_order(vec![
                self.pick_focus.clone(),
                self.password.read(cx).focus_handle(cx),
                self.read_focus.clone(),
                self.refresh_focus.clone(),
            ]);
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
            "certs.sectionFile",
            "certs.pickPfx",
            "certs.noFile",
            "certs.password",
            "certs.read",
            "certs.card.validFrom",
            "certs.card.noIdentity",
            "certs.card.serial",
            "certs.card.fingerprint",
            "certs.identity.personName",
            "certs.identity.organization",
            "certs.identity.taxCode",
            "certs.identity.citizenId",
            "certs.identity.budgetCode",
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
            thumbprint: String::new(),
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
