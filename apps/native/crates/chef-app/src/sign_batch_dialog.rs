//! Hộp thoại "Ký hàng loạt" viết tay (TASKS_RUST R6.24; FEATURES I31): ký nhiều file PDF bằng một chứng
//! thư `.pfx`/`.p12` và một bộ tùy chọn, qua `sign.batch` (việc độc lập, không cần tài liệu đang mở).
//! File ra thêm hậu tố vào tên (mặc định `_da-ky`), nên bản gốc không bị ghi đè. Sau khi chạy hiện bảng
//! kết quả từng file (đã ký, lỗi, bỏ qua, kiểm tra chữ ký) và nút ký lại các file lỗi.
//!
//! Chưa có: token (R6.05), kho Windows, ghi vào thư mục khác hoặc ghi đè bản gốc, chọn thư mục, mật khẩu
//! từng file mã hóa, vùng ký tự đặt, nhập PIN một lần cho lô token, kéo thả file, nối với quy trình.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::sign_anchor::{AnchorForm, FixedForm};
use crate::sign_batch::{
    BatchItem, BatchRow, DEFAULT_SUFFIX, ItemStatus, add_paths, error_key, parse_results,
    retry_paths, summarize,
};
use crate::sign_request::{
    BatchForm, BatchPlacement, BatchProblem, CertifyMode, DigestName, OutputMode, SignLevel,
    SignerChoice, batch_problem, build_batch_params,
};
use crate::viewer::Viewer;

/// Khóa i18n của vấn đề form.
pub fn problem_key(p: BatchProblem) -> &'static str {
    match p {
        BatchProblem::NoFiles => "signBatch.problem.noFiles",
        BatchProblem::NoTsa => "signBatch.problem.noTsa",
        BatchProblem::BadSuffix => "signBatch.problem.badSuffix",
        BatchProblem::NoFolder => "signBatch.problem.noFolder",
        BatchProblem::NoOverwriteConfirm => "signBatch.problem.noOverwriteConfirm",
        BatchProblem::BadRect => "signBatch.problem.badRect",
        BatchProblem::NoAnchorText => "signBatch.problem.noAnchorText",
    }
}

fn status_key(s: ItemStatus) -> &'static str {
    match s {
        ItemStatus::Signed => "signBatch.status.signed",
        ItemStatus::Failed => "signBatch.status.failed",
        ItemStatus::Skipped => "signBatch.status.skipped",
    }
}

/// Dòng chữ của một file trong bảng kết quả.
fn item_line(item: &BatchItem) -> String {
    let name = crate::sign_batch::file_name(&item.path);
    let mut line = format!("{} · {}", t(status_key(item.status)), name);
    match item.status {
        ItemStatus::Signed => {
            let key = format!(
                "signBatch.verify.{}",
                item.verification_status.as_deref().unwrap_or("none")
            );
            line.push_str(&format!(" · {}", t(&key)));
        }
        ItemStatus::Failed => {
            let reason = item
                .message
                .clone()
                .unwrap_or_else(|| t(&error_key(item.error_kind.as_deref())));
            line.push_str(&format!(" · {reason}"));
        }
        ItemStatus::Skipped => {}
    }
    line
}

pub struct BatchSignDialog {
    ctx: ProcessContext,
    files: Vec<BatchRow>,
    pfx_path: Option<String>,
    password: Entity<TextInput>,
    reason: Entity<TextInput>,
    location: Entity<TextInput>,
    anchor: Entity<TextInput>,
    /// 0 = ẩn, 1 = góc phải dưới trang cuối, 2 = dưới chữ mốc.
    placement: usize,
    verify_after: bool,
    stop_on_error: bool,
    tsa_urls: Vec<String>,
    results: Option<Vec<BatchItem>>,
    error: Option<String>,
    notice: Option<String>,
    add_focus: FocusHandle,
    pick_focus: FocusHandle,
    clear_focus: FocusHandle,
    retry_focus: FocusHandle,
    placement_focus: Vec<FocusHandle>,
    verify_focus: FocusHandle,
    stop_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for BatchSignDialog {}

impl ProcessView for BatchSignDialog {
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

impl BatchSignDialog {
    fn new(
        ctx: ProcessContext,
        tsa_urls: Vec<String>,
        return_to: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            ctx,
            files: Vec::new(),
            pfx_path: None,
            password: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("signDoc.password"));
                input.set_secure(true, cx);
                input
            }),
            reason: cx.new(|cx| TextInput::new(cx, t("signDoc.reason"))),
            location: cx.new(|cx| TextInput::new(cx, t("signDoc.location"))),
            anchor: cx.new(|cx| TextInput::new(cx, t("signDoc.anchor"))),
            placement: 0,
            verify_after: true,
            stop_on_error: false,
            tsa_urls,
            results: None,
            error: None,
            notice: None,
            add_focus: cx.focus_handle(),
            pick_focus: cx.focus_handle(),
            clear_focus: cx.focus_handle(),
            retry_focus: cx.focus_handle(),
            placement_focus: (0..3).map(|_| cx.focus_handle()).collect(),
            verify_focus: cx.focus_handle(),
            stop_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        }
    }

    fn add_files(&mut self, cx: &mut Context<Self>) {
        let picked = crate::dialogs::open_pdfs(self.ctx.initial_dir.as_deref());
        if picked.is_empty() {
            return;
        }
        let paths: Vec<String> = picked.iter().map(|p| p.display().to_string()).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let added = add_paths(&self.files, &refs);
        self.files = added.rows;
        self.notice = if added.over_limit {
            Some(t("signBatch.overLimit"))
        } else if added.duplicates > 0 {
            Some(t_with(
                "signBatch.duplicates",
                &[("count", &added.duplicates.to_string())],
            ))
        } else {
            None
        };
        self.results = None;
        cx.notify();
    }

    fn pick_pfx(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_pfx(self.ctx.initial_dir.as_deref()) {
            self.pfx_path = Some(path.display().to_string());
            self.error = None;
            cx.notify();
        }
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.files.clear();
        self.results = None;
        self.notice = None;
        cx.notify();
    }

    fn can_run(&self) -> bool {
        !self.runner.running && !self.files.is_empty() && self.pfx_path.is_some()
    }

    fn form(&self, cx: &Context<Self>) -> Option<BatchForm> {
        let password = self.password.read(cx).text().to_string();
        let placement = match self.placement {
            1 => BatchPlacement::Fixed(FixedForm::default()),
            2 => BatchPlacement::Anchor(AnchorForm {
                text: self.anchor.read(cx).text().trim().to_string(),
                ..AnchorForm::default()
            }),
            _ => BatchPlacement::Invisible,
        };
        Some(BatchForm {
            signer: SignerChoice::Pfx {
                pfx_path: self.pfx_path.clone()?,
                password: (!password.is_empty()).then_some(password),
            },
            level: SignLevel::BB,
            digest: DigestName::Sha256,
            tsa_urls: self.tsa_urls.clone(),
            reason: self.reason.read(cx).text().to_string(),
            location: self.location.read(cx).text().to_string(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
            placement,
            output_mode: OutputMode::Suffix,
            suffix: DEFAULT_SUFFIX.to_string(),
            folder: None,
            stop_on_error: self.stop_on_error,
            verify_after: self.verify_after,
            overwrite_confirmed: false,
            confirm_final_try: false,
        })
    }

    /// Chạy `sign.batch` trên các file `rows` (cả danh sách, hoặc chỉ file lỗi khi thử lại).
    fn start(&mut self, rows: Vec<BatchRow>, cx: &mut Context<Self>) {
        let Some(form) = self.form(cx) else {
            return;
        };
        if let Some(problem) = batch_problem(&rows, &form) {
            self.error = Some(t(problem_key(problem)));
            cx.notify();
            return;
        }
        let params = match build_batch_params(&rows, &form) {
            Ok(p) => p,
            Err(message) => {
                self.error = Some(message.to_string());
                cx.notify();
                return;
            }
        };
        self.error = None;
        self.results = None;
        self.password.update(cx, |input, cx| input.set_text("", cx));
        // `sign.batch` là việc độc lập: bỏ phiên của tài liệu đang mở để lõi không ghép vào phiên.
        let mut ctx = self.ctx.clone();
        ctx.session_id = None;
        ctx.source = None;
        ctx.guard = None;
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.batch",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => me.results = Some(parse_results(&ok.data)),
                    Err(JobFail::Cancelled) => me.error = Some(t("signBatch.cancelled")),
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.can_run() {
            self.start(self.files.clone(), cx);
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let Some(items) = self.results.as_ref() else {
            return;
        };
        let wanted: Vec<String> = retry_paths(items).into_iter().map(String::from).collect();
        let rows: Vec<BatchRow> = self
            .files
            .iter()
            .filter(|r| wanted.contains(&r.path))
            .cloned()
            .collect();
        if !rows.is_empty() && !self.runner.running {
            self.start(rows, cx);
        }
    }
}

impl Render for BatchSignDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let add_entity = entity.clone();
        let pick_entity = entity.clone();
        let clear_entity = entity.clone();
        let retry_entity = entity.clone();
        let placement_entity = entity.clone();
        let verify_entity = entity.clone();
        let stop_entity = entity.clone();
        let anchor_input = self.anchor.clone();
        let placement_items = [
            "signDoc.hidden",
            "signBatch.place.fixed",
            "signDoc.byAnchor",
        ]
        .iter()
        .enumerate()
        .map(|(i, key)| {
            ToggleItem::new(
                ("sign-batch-placement", i as u32),
                self.placement_focus[i].clone(),
                t(key),
            )
        })
        .collect::<Vec<_>>();

        let mut file_list = div().flex().flex_col().gap(px(2.));
        for row in &self.files {
            file_list = file_list.child(div().text_size(px(small)).child(row.name.clone()));
        }
        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Button::new("sign-batch-add", self.add_focus.clone())
                            .label(t("signBatch.addFiles"))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                add_entity.update(cx, |me, cx| me.add_files(cx));
                            }),
                    )
                    .child(
                        Button::new("sign-batch-clear", self.clear_focus.clone())
                            .label(t("signBatch.clear"))
                            .variant(Variant::Ghost)
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(self.files.is_empty())
                            .on_click(move |_, _, cx| {
                                clear_entity.update(cx, |me, cx| me.clear(cx));
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(t_with(
                                "signBatch.count",
                                &[("count", &self.files.len().to_string())],
                            )),
                    ),
            )
            .child(file_list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Button::new("sign-batch-pick", self.pick_focus.clone())
                            .label(t("signDoc.pickPfx"))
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
                            .child(self.pfx_path.clone().unwrap_or_else(|| t("signDoc.noFile"))),
                    ),
            )
            .child(
                TextField::new(
                    "sign-batch-password",
                    t("signDoc.password"),
                    self.password.clone(),
                )
                .dark(dark),
            )
            .child(
                TextField::new(
                    "sign-batch-reason",
                    t("signDoc.reason"),
                    self.reason.clone(),
                )
                .dark(dark),
            )
            .child(
                ToggleGroup::new(
                    "sign-batch-placement",
                    t("signDoc.placement"),
                    placement_items,
                )
                .selected(self.placement)
                .dark(dark)
                .on_change(move |i, _, cx| {
                    placement_entity.update(cx, |me, cx| {
                        me.placement = i;
                        cx.notify();
                    });
                }),
            )
            .when(self.placement == 2, |d| {
                d.child(
                    TextField::new("sign-batch-anchor", t("signDoc.anchor"), anchor_input)
                        .dark(dark),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(
                        Checkbox::new(
                            "sign-batch-verify",
                            self.verify_focus.clone(),
                            t("signBatch.verifyAfter"),
                            if self.verify_after {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                        )
                        .dark(dark)
                        .on_change(move |state, _, cx| {
                            let on = *state == CheckState::Checked;
                            verify_entity.update(cx, |me, cx| {
                                me.verify_after = on;
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        Checkbox::new(
                            "sign-batch-stop",
                            self.stop_focus.clone(),
                            t("signBatch.stopOnError"),
                            if self.stop_on_error {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                        )
                        .dark(dark)
                        .on_change(move |state, _, cx| {
                            let on = *state == CheckState::Checked;
                            stop_entity.update(cx, |me, cx| {
                                me.stop_on_error = on;
                                cx.notify();
                            });
                        }),
                    ),
            );
        if let Some(note) = self.notice.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(note),
            );
        }
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }
        if self.runner.running {
            main = main.child(div().text_size(px(small)).child(t("signBatch.progress")));
        }
        if let Some(items) = self.results.clone() {
            let sum = summarize(&items);
            let has_retry = !retry_paths(&items).is_empty();
            let mut table = div().flex().flex_col().gap(px(2.));
            for item in &items {
                let tone = match item.status {
                    ItemStatus::Signed => colors.muted,
                    _ => colors.danger,
                };
                table = table.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(tone))
                        .child(item_line(item)),
                );
            }
            main = main
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_size(px(small))
                        .child(t_with(
                            "signBatch.summary",
                            &[
                                ("total", &sum.total.to_string()),
                                ("signed", &sum.signed.to_string()),
                                ("failed", &sum.failed.to_string()),
                                ("skipped", &sum.skipped.to_string()),
                            ],
                        )),
                )
                .child(table)
                .when(has_retry, |d| {
                    d.child(
                        div().flex().child(
                            Button::new("sign-batch-retry", self.retry_focus.clone())
                                .label(t("signBatch.retry"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(self.runner.running)
                                .on_click(move |_, _, cx| {
                                    retry_entity.update(cx, |me, cx| me.retry(cx));
                                }),
                        ),
                    )
                });
        }

        let mut order = vec![
            self.add_focus.clone(),
            self.clear_focus.clone(),
            self.pick_focus.clone(),
            self.password.read(cx).focus_handle(cx),
            self.reason.read(cx).focus_handle(cx),
        ];
        order.extend(self.placement_focus.iter().cloned());
        if self.placement == 2 {
            order.push(self.anchor.read(cx).focus_handle(cx));
        }
        order.push(self.verify_focus.clone());
        order.push(self.stop_focus.clone());
        let dialog = TaskDialog::new("sign-batch-dialog", t("signBatch.title"), dark)
            .icon("icons/file-signature.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("signBatch.description"))
            .child(main)
            .run_label(t_with(
                "signBatch.run",
                &[("count", &self.files.len().to_string())],
            ))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại ký hàng loạt. Chỉ `Custom::BatchSign` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::BatchSign {
        return None;
    }
    let tsa_urls = ctx
        .settings
        .as_ref()
        .map(|s| crate::sign_dialogs::tsa_urls_of(&s.read(cx).value("tsaUrls")))
        .unwrap_or_default();
    custom_dialogs::mount(window, cx, |cx| {
        BatchSignDialog::new(ctx, tsa_urls, return_to, cx)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn result_lines_show_status_file_and_reason() {
        let signed = BatchItem {
            path: "C:/a/hop-dong.pdf".into(),
            output_path: Some("C:/a/hop-dong_da-ky.pdf".into()),
            status: ItemStatus::Signed,
            error_kind: None,
            message: None,
            verification_status: Some("valid".into()),
        };
        let line = item_line(&signed);
        assert!(line.contains("hop-dong.pdf"));
        let failed = BatchItem {
            status: ItemStatus::Failed,
            message: Some("hỏng".into()),
            verification_status: None,
            ..signed.clone()
        };
        assert!(item_line(&failed).ends_with("hỏng"));
    }

    #[test]
    fn batch_params_use_a_suffix_output_and_the_pfx_signer() {
        let rows = vec![BatchRow {
            path: "C:/a/x.pdf".into(),
            name: "x.pdf".into(),
            password: None,
        }];
        let form = BatchForm {
            signer: SignerChoice::Pfx {
                pfx_path: "C:/k.pfx".into(),
                password: Some("pw".into()),
            },
            level: SignLevel::BB,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: "Duyệt".into(),
            location: String::new(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
            placement: BatchPlacement::Fixed(FixedForm::default()),
            output_mode: OutputMode::Suffix,
            suffix: DEFAULT_SUFFIX.into(),
            folder: None,
            stop_on_error: false,
            verify_after: true,
            overwrite_confirmed: false,
            confirm_final_try: false,
        };
        assert_eq!(batch_problem(&rows, &form), None);
        let p = build_batch_params(&rows, &form).unwrap();
        assert_eq!(p["signer"]["kind"], "pfx");
        assert_eq!(p["output"], json!({"mode": "suffix", "suffix": "_da-ky"}));
        assert_eq!(p["placement"]["kind"], "fixed");
        assert_eq!(p["verifyAfter"], true);
        assert_eq!(batch_problem(&[], &form), Some(BatchProblem::NoFiles));
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "signBatch.title",
            "signBatch.description",
            "signBatch.addFiles",
            "signBatch.clear",
            "signBatch.count",
            "signBatch.duplicates",
            "signBatch.overLimit",
            "signBatch.run",
            "signBatch.progress",
            "signBatch.cancelled",
            "signBatch.summary",
            "signBatch.retry",
            "signBatch.verifyAfter",
            "signBatch.stopOnError",
            "signBatch.place.fixed",
            "signBatch.errUnknown",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for p in [
            BatchProblem::NoFiles,
            BatchProblem::NoTsa,
            BatchProblem::BadSuffix,
            BatchProblem::NoFolder,
            BatchProblem::NoOverwriteConfirm,
            BatchProblem::BadRect,
            BatchProblem::NoAnchorText,
        ] {
            keys.push(problem_key(p).into());
        }
        for s in [ItemStatus::Signed, ItemStatus::Failed, ItemStatus::Skipped] {
            keys.push(status_key(s).into());
        }
        for v in [
            "valid",
            "valid-with-warnings",
            "unknown",
            "invalid",
            "unsigned",
            "none",
        ] {
            keys.push(format!("signBatch.verify.{v}"));
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key.as_str()), "{lang:?}: thiếu {key}");
            }
        }
    }
}
