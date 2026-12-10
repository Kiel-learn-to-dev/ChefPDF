//! Panel kiểm tra chữ ký viết tay (TASKS_RUST R6.27; FEATURES I34): chạy `sign.verify` khi mở, liệt kê
//! từng chữ ký theo mức nghiêm trọng (trạng thái có biểu tượng và chữ, không chỉ màu), người ký, thời
//! điểm ký, mức chữ ký và tóm tắt lý do. Không đổi tài liệu. Logic thuần ở `sign_verify_model.rs`.
//!
//! Mỗi thẻ mở rộng được: chuỗi chứng thư, kết quả thu hồi (OCSP/CRL) và nút "Xem bản đã ký"
//! (`sign.extractRevision`, mở thành tab mới). Cài đặt tin cậy là hộp thoại riêng (R6.28).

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
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, Target, spawn_job,
    spawn_jobs, wire,
};
use crate::sign_verify_model::{
    Icon, Lang, SigItem, Tone, TrustRow, can_remove, chain_lines, common_name_of, parse_items,
    parse_trust, revocation_key, signer_of, sort_by_severity, status_style, summary_of,
    timestamp_line,
};
use crate::viewer::Viewer;

pub struct VerifyDialog {
    ctx: ProcessContext,
    /// None: đang kiểm tra lần đầu.
    items: Option<Vec<SigItem>>,
    error: Option<String>,
    need_scan: bool,
    refresh_focus: FocusHandle,
    /// Thẻ nào đang mở chi tiết, và tiêu điểm của hai nút mỗi thẻ (cùng thứ tự `items`).
    open: Vec<bool>,
    detail_focus: Vec<FocusHandle>,
    revision_focus: Vec<FocusHandle>,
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
pub(crate) fn tone_pack(dark: bool, success: bool) -> u32 {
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
            open: Vec::new(),
            detail_focus: Vec::new(),
            revision_focus: Vec::new(),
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
                    Ok(ok) => {
                        let items = sort_by_severity(&parse_items(&ok.data));
                        me.open = vec![false; items.len()];
                        me.detail_focus = items.iter().map(|_| cx.focus_handle()).collect();
                        me.revision_focus = items.iter().map(|_| cx.focus_handle()).collect();
                        me.items = Some(items);
                    }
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

    /// `sign.extractRevision`: ghi bản tài liệu như lúc ký ra thư mục tạm rồi mở thành tab mới.
    fn view_revision(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.as_ref().and_then(|v| v.get(index)).cloned() else {
            return;
        };
        let Some(source) = self.ctx.source.clone() else {
            return;
        };
        if self.runner.running || item.revision_index.is_none() {
            return;
        }
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("document");
        let safe: String = item
            .field_name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let out = std::env::temp_dir()
            .join("ChefPDF")
            .join("signed-revisions")
            .join(format!("{stem}-{safe}.pdf"));
        let params = json!({
            "path": source.to_string_lossy().trim_start_matches(r"\\?\"),
            "fieldName": item.field_name,
            "outputPath": out.to_string_lossy(),
        });
        self.error = None;
        let ctx = self.ctx.clone();
        spawn_jobs(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.extractRevision",
            vec![(Target::None, params)],
            |me, outcome, cx| {
                match outcome {
                    Ok(done) => {
                        if let Some(path) = done.first().and_then(|j| j.outputs.first()) {
                            cx.emit(ProcessEvent::OpenFile(path.into()));
                        }
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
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
                for (index, item) in items.iter().enumerate() {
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
                    if let Some(ts_line) = timestamp_line(
                        item,
                        &t("sig.panel.timestamp"),
                        &t("sig.panel.timestampBad"),
                    ) {
                        card = card.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(ts_line),
                        );
                    }
                    if !summary.is_empty() {
                        card = card.child(div().text_size(px(small)).child(summary));
                    }
                    let is_open = self.open.get(index).copied().unwrap_or(false);
                    let toggle_entity = entity.clone();
                    let revision_entity = entity.clone();
                    let can_view = item.revision_index.is_some() && self.ctx.source.is_some();
                    let mut actions = div().flex().items_center().gap(px(8.)).child(
                        Button::new(
                            gpui::SharedString::from(format!("verify-detail-{index}")),
                            self.detail_focus[index].clone(),
                        )
                        .label(t(if is_open {
                            "sig.panel.hideDetail"
                        } else {
                            "sig.panel.showDetail"
                        }))
                        .variant(Variant::Ghost)
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            toggle_entity.update(cx, |me, cx| {
                                if let Some(flag) = me.open.get_mut(index) {
                                    *flag = !*flag;
                                }
                                cx.notify();
                            });
                        }),
                    );
                    if can_view {
                        actions = actions.child(
                            Button::new(
                                gpui::SharedString::from(format!("verify-revision-{index}")),
                                self.revision_focus[index].clone(),
                            )
                            .label(t("sig.panel.viewVersion"))
                            .variant(Variant::Ghost)
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(self.runner.running)
                            .on_click(move |_, _, cx| {
                                revision_entity.update(cx, |me, cx| me.view_revision(index, cx));
                            }),
                        );
                    }
                    card = card.child(actions);
                    if is_open {
                        let muted = rgba(colors.muted);
                        let heading = |key: &str| {
                            div()
                                .text_size(px(small))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(t(key))
                        };
                        let line =
                            |text: String| div().text_size(px(small)).text_color(muted).child(text);
                        card = card.child(heading("sig.panel.chain"));
                        let chain = chain_lines(
                            item,
                            &t("sig.panel.trusted"),
                            &t("sig.panel.notTrusted"),
                            &t("sig.trust.col.expiry"),
                        );
                        if chain.is_empty() {
                            card = card.child(line(t("sig.panel.noChain")));
                        }
                        chef_ui::a11y::register(chef_ui::a11y::Registered {
                            id: format!("verify-chain-{index}"),
                            role: "list",
                            name: t("sig.panel.chain"),
                            disabled: false,
                            focused: false,
                            hovered: false,
                            checked: None,
                            value: Some(chain.join(" | ")),
                            bounds: None,
                        });
                        for text in chain {
                            card = card.child(line(text));
                        }
                        card = card.child(heading("sig.panel.revocation"));
                        let mut revocation_texts: Vec<String> = Vec::new();
                        if item.revocation.is_empty() {
                            card = card.child(line(t("sig.panel.noRevocation")));
                        }
                        for row in &item.revocation {
                            let status =
                                revocation_key(&row.status).map_or_else(|| row.status.clone(), t);
                            let source = match row.source.as_str() {
                                "embedded" | "crl" | "ocsp" | "none" => {
                                    t(&format!("sig.panel.revSource.{}", row.source))
                                }
                                other => other.to_string(),
                            };
                            let text =
                                format!("{} · {source} · {status}", common_name_of(&row.cert));
                            revocation_texts.push(text.clone());
                            card = card.child(line(text));
                        }
                        chef_ui::a11y::register(chef_ui::a11y::Registered {
                            id: format!("verify-revocation-{index}"),
                            role: "list",
                            name: t("sig.panel.revocation"),
                            disabled: false,
                            focused: false,
                            hovered: false,
                            checked: None,
                            value: Some(revocation_texts.join(" | ")),
                            bounds: None,
                        });
                    }
                    chef_ui::a11y::register(chef_ui::a11y::Registered {
                        id: format!("verify-sig-{index}"),
                        role: "status",
                        name: format!("{} · {}", t(key), signer_of(item)),
                        disabled: false,
                        focused: false,
                        hovered: false,
                        checked: None,
                        value: Some(format!(
                            "{when} | {}",
                            item.timestamp_time.as_deref().unwrap_or("")
                        )),
                        bounds: None,
                    });
                    main = main.child(card);
                }
            }
        }
        if let Some(message) = self.error.clone() {
            chef_ui::a11y::register(chef_ui::a11y::Registered {
                id: "verify-error".into(),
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
        let on_refresh = entity.clone();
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
        let mut tab_order = Vec::new();
        for i in 0..self.detail_focus.len() {
            tab_order.push(self.detail_focus[i].clone());
            tab_order.push(self.revision_focus[i].clone());
        }
        tab_order.push(self.refresh_focus.clone());
        let dialog = TaskDialog::new("verify-dialog", t("opDialog.sign_verify.title"), dark)
            .icon("icons/shield-check.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .child(main)
            .run_label(t("sig.panel.refresh"))
            .can_run(!self.runner.running)
            .tab_order(tab_order);
        wire(dialog, self, cx, |me, cx| me.scan(cx))
    }
}

// ---------------------------------------------------------------------------------------------
// Kho chứng thư tin cậy (R6.28; FEATURES I35)
// ---------------------------------------------------------------------------------------------

/// Hộp thoại kho tin cậy: liệt kê gốc đóng gói và chứng thư của bạn, thêm từ file, xóa của bạn.
pub struct TrustDialog {
    ctx: ProcessContext,
    /// None: đang đọc lần đầu.
    rows: Option<Vec<TrustRow>>,
    error: Option<String>,
    need_scan: bool,
    add_focus: FocusHandle,
    /// Một nút Xóa cho mỗi dòng (chỉ dòng của bạn bật).
    remove_focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
}

impl EventEmitter<ProcessEvent> for TrustDialog {}

impl ProcessView for TrustDialog {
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

impl TrustDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            rows: None,
            error: None,
            need_scan: true,
            add_focus: cx.focus_handle(),
            remove_focus: Vec::new(),
            return_to,
            runner: Runner::default(),
        }
    }

    fn apply_rows(&mut self, mut rows: Vec<TrustRow>, cx: &mut Context<Self>) {
        // Chứng thư của bạn lên đầu: đó là những dòng có thao tác, không bị đẩy xuống sau danh sách gốc dài.
        rows.sort_by_key(|r| !r.entry.user_added);
        self.remove_focus = rows.iter().map(|_| cx.focus_handle()).collect();
        self.rows = Some(rows);
    }

    /// Chạy một op của kho tin cậy; xong thì đọc lại danh sách (kể cả khi lỗi, để thấy trạng thái thật).
    fn run_op(&mut self, op: &'static str, params: serde_json::Value, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            op,
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(_) => {}
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                me.need_scan = true;
                cx.notify();
            },
        );
        cx.notify();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let keep_error = self.error.clone();
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.trustList",
            json!({}),
            move |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        me.apply_rows(parse_trust(&ok.data, now), cx);
                        me.error = keep_error;
                    }
                    Err(JobFail::Cancelled) => me.apply_rows(Vec::new(), cx),
                    Err(JobFail::Failed(message)) => {
                        me.apply_rows(Vec::new(), cx);
                        me.error = Some(message);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let Some(path) = crate::dialogs::open_certificate(self.ctx.initial_dir.as_deref()) else {
            return;
        };
        self.run_op(
            "sign.trustAdd",
            json!({"path": path.display().to_string(), "group": "user"}),
            cx,
        );
    }

    fn remove(&mut self, fingerprint: &str, cx: &mut Context<Self>) {
        self.run_op(
            "sign.trustRemove",
            json!({"fingerprintSha256": fingerprint}),
            cx,
        );
    }
}

impl Render for TrustDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_scan && !self.runner.running {
            self.need_scan = false;
            self.scan(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let mut main = div().flex().flex_col().w_full().gap(px(8.));
        match &self.rows {
            None => {
                main = main.child(div().text_size(px(small)).child(t("sig.trust.loading")));
            }
            Some(rows) if rows.is_empty() => {
                main = main.child(div().text_size(px(small)).child(t("sig.trust.empty")));
            }
            Some(rows) => {
                for (index, row) in rows.iter().enumerate() {
                    let owner = if row.entry.user_added {
                        t("sig.trust.yours")
                    } else {
                        t("sig.trust.bundled")
                    };
                    let mut meta = format!(
                        "{} · {} · {}: {}",
                        t(row.entry.group.label_key()),
                        owner,
                        t("sig.trust.col.expiry"),
                        crate::cert_model::format_date(&row.entry.not_after, 0)
                    );
                    if row.expiring {
                        meta = format!("! {meta} · {}", t("sig.trust.expiringSoon"));
                    }
                    let mut line = div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .p(px(8.))
                        .border_1()
                        .border_color(rgba(colors.border))
                        .rounded(px(8.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(row.entry.subject.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(small))
                                        .text_color(rgba(colors.muted))
                                        .child(meta),
                                ),
                        );
                    if can_remove(&row.entry)
                        && let Some(focus) = self.remove_focus.get(index).cloned()
                    {
                        let on = entity.clone();
                        let fingerprint = row.fingerprint.clone();
                        line = line.child(
                            Button::new(format!("trust-remove-{index}"), focus)
                                .label(t("sig.trust.remove"))
                                .variant(Variant::Ghost)
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(self.runner.running)
                                .on_click(move |_, _, cx| {
                                    on.update(cx, |me, cx| me.remove(&fingerprint, cx));
                                }),
                        );
                    }
                    main = main.child(line);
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
        let on_add = entity;
        main = main.child(
            div().flex().child(
                Button::new("trust-add", self.add_focus.clone())
                    .label(t("sig.trust.add"))
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running)
                    .on_click(move |_, _, cx| {
                        on_add.update(cx, |me, cx| me.add(cx));
                    }),
            ),
        );
        let mut order = vec![self.add_focus.clone()];
        order.extend(self.remove_focus.iter().cloned());
        let dialog = TaskDialog::new("trust-dialog", t("sig.trust.title"), dark)
            .icon("icons/shield-check.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("sig.trust.description"))
            .child(main)
            .run_label(t("sig.trust.add"))
            .can_run(!self.runner.running)
            .tab_order(order);
        wire(dialog, self, cx, |me, cx| me.add(cx))
    }
}

// ---------------------------------------------------------------------------------------------
// Kiểm tra chữ ký hàng loạt (R6.29; FEATURES I36)
// ---------------------------------------------------------------------------------------------

use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::text_input::TextInput;
use gpui::{Entity, Focusable};

use crate::verify_batch_model::{
    self as vb, Form as BatchForm, Format as BatchFormat, Problem as BatchProblem, Scope,
    VerifyResult,
};

/// Kiểm tra cả một thư mục và ghi báo cáo CSV hoặc Excel (`sign.verifyBatch`). Chỉ nguồn thư mục:
/// danh sách file và gốc tin cậy thêm chưa có giao diện (tham số vẫn đủ trong `verify_batch_model`).
pub struct VerifyBatchDialog {
    ctx: ProcessContext,
    folder: Entity<TextInput>,
    report: Entity<TextInput>,
    recursive: bool,
    format: BatchFormat,
    result: Option<VerifyResult>,
    error: Option<String>,
    recursive_focus: FocusHandle,
    format_focus: Vec<FocusHandle>,
    reveal_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
}

impl EventEmitter<ProcessEvent> for VerifyBatchDialog {}

impl ProcessView for VerifyBatchDialog {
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

/// Khóa i18n của thông báo lỗi nhập liệu.
fn problem_key(problem: BatchProblem) -> &'static str {
    match problem {
        BatchProblem::NoInput => "verifyBatch.problem.noInput",
        BatchProblem::NoReport => "verifyBatch.problem.noReport",
        BatchProblem::Extension => "verifyBatch.problem.extension",
    }
}

/// Khóa i18n của một trạng thái trong phần tóm tắt (trạng thái lạ rơi về "Khác").
fn status_key(status: &str) -> String {
    if vb::STATUS_ORDER.contains(&status) {
        format!("verifyBatch.status.{status}")
    } else {
        "verifyBatch.status.other".to_string()
    }
}

impl VerifyBatchDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            folder: cx.new(|cx| TextInput::new(cx, t("verifyBatch.noFolder"))),
            report: cx.new(|cx| TextInput::new(cx, t("verifyBatch.noReport"))),
            recursive: true,
            format: BatchFormat::Csv,
            result: None,
            error: None,
            recursive_focus: cx.focus_handle(),
            format_focus: (0..3).map(|_| cx.focus_handle()).collect(),
            reveal_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
        }
    }

    /// Form đang nhập. Báo cáo để trống thì đặt trong chính thư mục được kiểm tra.
    fn form(&self, cx: &Context<Self>) -> BatchForm {
        let folder = self.folder.read(cx).text().trim().to_string();
        let report = self.report.read(cx).text().trim().to_string();
        let report_path = if !report.is_empty() {
            vb::with_format(Some(&report), self.format)
        } else if !folder.is_empty() {
            Some(vb::default_report_path(&folder, self.format))
        } else {
            None
        };
        BatchForm {
            scope: Scope::Folder,
            folder: (!folder.is_empty()).then_some(folder),
            recursive: self.recursive,
            format: self.format,
            report_path,
            ..Default::default()
        }
    }

    fn can_run(&self, cx: &Context<Self>) -> bool {
        !self.runner.running && vb::problem(&self.form(cx)).is_none()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let form = self.form(cx);
        if self.runner.running {
            return;
        }
        if let Some(problem) = vb::problem(&form) {
            self.error = Some(t(problem_key(problem)));
            cx.notify();
            return;
        }
        self.error = None;
        self.result = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.verifyBatch",
            vb::params(&form),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => match vb::parse_result(&ok.data) {
                        Some(result) => me.result = Some(result),
                        None => me.error = Some(t("verifyBatch.badResult")),
                    },
                    Err(JobFail::Cancelled) => me.error = Some(t("verifyBatch.cancelled")),
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for VerifyBatchDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let folder_focus = self.folder.read(cx).focus_handle(cx);
        let report_focus = self.report.read(cx).focus_handle(cx);
        let on_recursive = entity.clone();
        let on_format = entity.clone();
        let items: Vec<ToggleItem> = [("csv", "CSV"), ("xlsx", "Excel (.xlsx)"), ("pdf", "PDF")]
            .iter()
            .enumerate()
            .map(|(i, (id, label))| {
                ToggleItem::new(
                    format!("vbatch-format-{id}"),
                    self.format_focus[i].clone(),
                    *label,
                )
            })
            .collect();

        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(
                TextField::new(
                    "vbatch-folder",
                    t("verifyBatch.scopeFolder"),
                    self.folder.clone(),
                )
                .dark(dark),
            )
            .child(
                Checkbox::new(
                    "vbatch-recursive",
                    self.recursive_focus.clone(),
                    t("verifyBatch.recursive"),
                    if self.recursive {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                )
                .dark(dark)
                .on_change(move |state, _, cx| {
                    let on = *state == CheckState::Checked;
                    on_recursive.update(cx, |me, cx| {
                        me.recursive = on;
                        cx.notify();
                    });
                }),
            )
            .child(
                ToggleGroup::new("vbatch-format", t("verifyBatch.format"), items)
                    .selected(match self.format {
                        BatchFormat::Csv => 0,
                        BatchFormat::Xlsx => 1,
                        BatchFormat::Pdf => 2,
                    })
                    .dark(dark)
                    .on_change(move |index, _, cx| {
                        on_format.update(cx, |me, cx| {
                            me.format = match index {
                                1 => BatchFormat::Xlsx,
                                2 => BatchFormat::Pdf,
                                _ => BatchFormat::Csv,
                            };
                            cx.notify();
                        });
                    }),
            )
            .child(
                TextField::new(
                    "vbatch-report",
                    t("verifyBatch.reportPath"),
                    self.report.clone(),
                )
                .dark(dark),
            );

        if let Some(result) = self.result.clone() {
            let mut summary = div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(10.))
                .border_1()
                .border_color(rgba(colors.border))
                .rounded(px(8.))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t("verifyBatch.summary")),
                )
                .child(div().text_size(px(small)).child(t_with(
                    "verifyBatch.totals",
                    &[
                        ("files", &result.files.to_string()),
                        ("signatures", &result.signatures.to_string()),
                    ],
                )));
            for (status, count) in &result.by_status {
                summary = summary.child(
                    div()
                        .text_size(px(small))
                        .child(format!("{}: {count}", t(&status_key(status)))),
                );
            }
            let report_path = result.report_path.clone();
            summary = summary
                .child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(result.report_path),
                )
                .child(
                    div().flex().child(
                        Button::new("vbatch-reveal", self.reveal_focus.clone())
                            .label(t("verifyBatch.openReport"))
                            .variant(Variant::Ghost)
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, _| {
                                crate::process::reveal_in_folder(&report_path);
                            }),
                    ),
                );
            main = main.child(summary);
        }
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }
        let mut order = vec![folder_focus, self.recursive_focus.clone()];
        order.extend(self.format_focus.iter().cloned());
        order.push(report_focus);
        order.push(self.reveal_focus.clone());
        let dialog = TaskDialog::new("vbatch-dialog", t("verifyBatch.title"), dark)
            .icon("icons/shield-check.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("verifyBatch.description"))
            .child(main)
            .run_label(t("verifyBatch.run"))
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, |me, cx| me.run(cx))
    }
}

/// Mở panel kiểm tra, kho tin cậy hoặc kiểm tra hàng loạt; mã khác rơi về hộp thoại schema.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    match kind {
        Custom::VerifyPanel => {
            custom_dialogs::mount(window, cx, |cx| VerifyDialog::new(ctx, return_to, cx))
        }
        Custom::Trust => {
            custom_dialogs::mount(window, cx, |cx| TrustDialog::new(ctx, return_to, cx))
        }
        Custom::VerifyBatch => {
            custom_dialogs::mount(window, cx, |cx| VerifyBatchDialog::new(ctx, return_to, cx))
        }
        _ => None,
    }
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
            "sig.panel.timestamp",
            "sig.panel.timestampBad",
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
    #[test]
    fn trust_and_batch_text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "sig.trust.title",
            "sig.trust.description",
            "sig.trust.loading",
            "sig.trust.empty",
            "sig.trust.add",
            "sig.trust.remove",
            "sig.trust.bundled",
            "sig.trust.yours",
            "sig.trust.expiringSoon",
            "sig.trust.col.expiry",
            "sig.trust.group.publicCa",
            "sig.trust.group.govCa",
            "sig.trust.group.user",
            "verifyBatch.title",
            "verifyBatch.description",
            "verifyBatch.scopeFolder",
            "verifyBatch.noFolder",
            "verifyBatch.noReport",
            "verifyBatch.recursive",
            "verifyBatch.format",
            "verifyBatch.reportPath",
            "verifyBatch.summary",
            "verifyBatch.totals",
            "verifyBatch.openReport",
            "verifyBatch.run",
            "verifyBatch.badResult",
            "verifyBatch.cancelled",
            "verifyBatch.status.other",
        ]
        .iter()
        .map(|k| k.to_string())
        .collect();
        for problem in [
            BatchProblem::NoInput,
            BatchProblem::NoReport,
            BatchProblem::Extension,
        ] {
            keys.push(problem_key(problem).to_string());
        }
        for status in vb::STATUS_ORDER {
            keys.push(status_key(status));
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn unknown_batch_status_falls_back_to_other() {
        assert_eq!(status_key("valid"), "verifyBatch.status.valid");
        assert_eq!(status_key("weird"), "verifyBatch.status.other");
    }
}
