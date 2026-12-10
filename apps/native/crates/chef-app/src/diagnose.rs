//! Hộp thoại "Chẩn đoán token" viết tay (TASKS_RUST R6.06; FEATURES I6, I7), thay hộp thoại schema của
//! `sign.diagnoseToken` và `sign.driverScan`.
//!
//! Khi mở: quét driver (`sign.driverScan`, không nạp driver nên không treo) để điền ô chọn driver, và
//! chạy chẩn đoán với driver tìm thấy đầu tiên. Mỗi bước một dòng có ký hiệu và chữ trạng thái (không
//! chỉ màu), tiêu đề, chi tiết, và cách sửa cho bước cảnh báo hoặc lỗi. Trạng thái PIN cần chú ý thì
//! hiện băng cảnh báo trên cùng. Nút "Sao chép báo cáo" chép báo cáo văn bản cho bộ phận hỗ trợ.
//!
//! Không bao giờ gửi PIN: lõi không đăng nhập khi chẩn đoán, và hộp thoại chỉ chạy lại khi người dùng
//! bấm (không tự thử lại). Logic thuần ở `diag_model.rs` và các hàm thuần dưới đây.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::i18n::{t, t_with, tn};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, ClipboardItem, Context, EventEmitter, FocusHandle, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::diag_model::{
    Lang, Overall, ReportLabels, Status, Step, build_report, localized, order_steps, overall_of,
    parse_steps, pin_alert,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::verify_dialogs::tone_pack;
use crate::viewer::Viewer;

const DRIVER_SELECT: &str = "diag-driver";

/// Một driver có trên máy, lấy từ `sign.driverScan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverOption {
    pub path: String,
    pub label: String,
}

/// Driver có thật trên máy (`exists`), mỗi đường dẫn một lần, giữ thứ tự quét. Nhãn "CA · mẫu".
pub fn driver_options(data: &Value) -> Vec<DriverOption> {
    let mut out: Vec<DriverOption> = Vec::new();
    let rows = data
        .get("drivers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for row in rows {
        if row.get("exists").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(path) = row.get("path").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() || out.iter().any(|d| d.path == path) {
            continue;
        }
        let text = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("").trim();
        let label = match (text("ca"), text("model")) {
            ("", "") => path.to_string(),
            (ca, "") => ca.to_string(),
            ("", model) => model.to_string(),
            (ca, model) => format!("{ca} · {model}"),
        };
        out.push(DriverOption {
            path: path.to_string(),
            label,
        });
    }
    out
}

/// Tham số `sign.diagnoseToken`. Không có driver: lõi dùng driver tìm thấy đầu tiên. Không bao giờ có
/// PIN (tiêu chí 3).
pub fn diagnose_params(module_path: Option<&str>) -> Value {
    match module_path {
        Some(path) => json!({ "modulePath": path }),
        None => json!({}),
    }
}

/// Driver lõi đã tự chọn khi chạy ở chế độ "tự chọn": chi tiết của bước `driver_found` khi đạt.
pub fn found_driver(steps: &[Step]) -> Option<String> {
    steps
        .iter()
        .find(|s| s.id == "driver_found" && s.status == Status::Ok)
        .map(|s| s.detail.trim().to_string())
        .filter(|d| !d.is_empty())
}

/// Ký hiệu và khóa chữ trạng thái của một bước.
pub fn status_mark(status: Status) -> (&'static str, &'static str) {
    match status {
        Status::Ok => ("✓", "diag.status.ok"),
        Status::Warn => ("!", "diag.status.warn"),
        Status::Fail => ("✕", "diag.status.fail"),
        Status::Skipped => ("–", "diag.status.skipped"),
    }
}

fn overall_mark(overall: Overall) -> (&'static str, &'static str) {
    match overall {
        Overall::Ok => ("✓", "diag.overall.ok"),
        Overall::Warn => ("!", "diag.overall.warn"),
        Overall::Fail => ("✕", "diag.overall.fail"),
    }
}

fn lang() -> Lang {
    match chef_ui::i18n::language() {
        chef_ui::i18n::Lang::Vi => Lang::Vi,
        chef_ui::i18n::Lang::En => Lang::En,
    }
}

pub struct DiagnoseDialog {
    ctx: ProcessContext,
    return_to: FocusHandle,
    /// Job chẩn đoán.
    runner: Runner,
    /// Job quét driver, chạy song song với lần chẩn đoán đầu.
    scan_runner: Runner,
    need_start: bool,
    /// None: chưa quét xong.
    drivers: Option<Vec<DriverOption>>,
    scan_error: Option<String>,
    /// 0: tự chọn; i > 0: `drivers[i - 1]`.
    driver_index: usize,
    /// Driver của lần chẩn đoán đang hiện (None: tự chọn).
    checked_module: Option<String>,
    steps: Option<Vec<Step>>,
    error: Option<String>,
    generated_at: String,
    copied: bool,
    copy_focus: FocusHandle,
}

impl EventEmitter<ProcessEvent> for DiagnoseDialog {}

impl ProcessView for DiagnoseDialog {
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

impl DiagnoseDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            return_to,
            runner: Runner::default(),
            scan_runner: Runner::default(),
            need_start: true,
            drivers: None,
            scan_error: None,
            driver_index: 0,
            checked_module: None,
            steps: None,
            error: None,
            generated_at: String::new(),
            copied: false,
            copy_focus: cx.focus_handle(),
        }
    }

    fn selected_module(&self) -> Option<String> {
        let index = self.driver_index.checked_sub(1)?;
        self.drivers.as_ref()?.get(index).map(|d| d.path.clone())
    }

    fn scan_drivers(&mut self, cx: &mut Context<Self>) {
        if self.scan_runner.running {
            return;
        }
        self.scan_error = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.scan_runner,
            &ctx,
            "sign.driverScan",
            json!({ "probe": false }),
            |me, outcome, cx| {
                let previous = me.selected_module();
                match outcome {
                    Ok(ok) => me.drivers = Some(driver_options(&ok.data)),
                    Err(JobFail::Cancelled) => me.drivers = Some(Vec::new()),
                    Err(JobFail::Failed(message)) => {
                        me.drivers = Some(Vec::new());
                        me.scan_error = Some(t_with("diag.scanError", &[("message", &message)]));
                    }
                }
                // Giữ driver đang chọn nếu còn trong danh sách mới.
                me.driver_index = previous
                    .and_then(|path| {
                        me.drivers
                            .as_ref()?
                            .iter()
                            .position(|d| d.path == path)
                            .map(|i| i + 1)
                    })
                    .unwrap_or(0);
                cx.notify();
            },
        );
    }

    /// Chạy chẩn đoán một lần. Chỉ gọi khi mở hộp thoại, khi bấm "Chạy lại" và khi đổi driver; không tự
    /// chạy lại sau lỗi.
    fn diagnose(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.error = None;
        self.copied = false;
        let module = self.selected_module();
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.diagnoseToken",
            diagnose_params(module.as_deref()),
            move |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let steps = order_steps(&parse_steps(&ok.data));
                        me.checked_module = module.or_else(|| found_driver(&steps));
                        me.steps = Some(steps);
                        me.generated_at = crate::settings::now_iso_8601();
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
                        me.steps = None;
                        me.error = Some(t_with("diag.error", &[("message", &message)]));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// "Chạy lại": quét driver lại (có thể vừa cắm token hoặc cài driver) và chẩn đoán lại.
    fn rerun(&mut self, cx: &mut Context<Self>) {
        self.scan_drivers(cx);
        self.diagnose(cx);
    }

    fn choose_driver(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == self.driver_index || self.runner.running {
            return;
        }
        self.driver_index = index;
        self.diagnose(cx);
    }

    fn report(&self) -> Option<String> {
        let steps = self.steps.as_ref()?;
        let (title, generated_at, driver, fix, no_driver) = (
            t("diag.reportTitle"),
            t("diag.generatedAt"),
            t("diag.driverLabel"),
            t("diag.fix"),
            t("diag.noDriver"),
        );
        let overall = [
            t("diag.overall.ok"),
            t("diag.overall.warn"),
            t("diag.overall.fail"),
        ];
        let status = [
            t("diag.status.ok"),
            t("diag.status.warn"),
            t("diag.status.fail"),
            t("diag.status.skipped"),
        ];
        let labels = ReportLabels {
            title: &title,
            generated_at: &generated_at,
            driver: &driver,
            overall: [&overall[0], &overall[1], &overall[2]],
            status: [&status[0], &status[1], &status[2], &status[3]],
            fix: &fix,
            no_driver: &no_driver,
        };
        Some(build_report(
            steps,
            overall_of(steps),
            lang(),
            &labels,
            self.checked_module.as_deref(),
            &self.generated_at,
        ))
    }

    fn copy_report(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.report() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.copied = true;
            cx.notify();
        }
    }
}

impl Render for DiagnoseDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_start {
            self.need_start = false;
            self.scan_drivers(cx);
            self.diagnose(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let warn = tone_pack(dark, false);
        let success = tone_pack(dark, true);
        let tone = |status: Status| match status {
            Status::Ok => success,
            Status::Warn => warn,
            Status::Fail => colors.danger,
            Status::Skipped => colors.muted,
        };
        let lang = lang();

        let mut main = div().flex().flex_col().w_full().gap(px(10.));

        // Ô chọn driver từ lần quét.
        let mut options: Vec<SharedString> = vec![t("diag.driverAuto").into()];
        if let Some(drivers) = &self.drivers {
            options.extend(drivers.iter().map(|d| SharedString::from(d.label.clone())));
        }
        let select_focus = select::trigger_focus(DRIVER_SELECT, window, cx);
        let on_driver = entity.clone();
        main = main.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(small))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(t("diag.driverSelect")),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Select::new(DRIVER_SELECT, t("diag.driverSelect"), options)
                            .selected(self.driver_index)
                            .dark(dark)
                            .on_change(move |index, _, cx| {
                                on_driver.update(cx, |me, cx| me.choose_driver(index, cx));
                            }),
                    ),
                ),
        );
        let scan_line = match (&self.drivers, &self.scan_error) {
            (_, Some(message)) => Some((message.clone(), colors.danger)),
            (Some(d), None) if d.is_empty() => Some((t("diag.driversNone"), warn)),
            (Some(d), None) => Some((tn("diag.driversFound", d.len() as i64, &[]), colors.muted)),
            (None, None) => None,
        };
        if let Some((text, color)) = scan_line {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(color))
                    .child(text),
            );
        }
        if self.steps.is_some() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(format!(
                        "{}: {}",
                        t("diag.driverLabel"),
                        self.checked_module
                            .clone()
                            .unwrap_or_else(|| t("diag.noDriver"))
                    )),
            );
        }

        if self.runner.running && self.steps.is_none() {
            main = main.child(div().text_size(px(small)).child(t("diag.running")));
        }
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        if let Some(steps) = &self.steps {
            // Băng cảnh báo PIN: đừng nhập sai thêm.
            if let Some(alert) = pin_alert(steps) {
                let (title, fix) = localized(alert, lang);
                let color = tone(alert.status);
                let mut banner = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(10.))
                    .border_2()
                    .border_color(rgba(color))
                    .rounded(px(8.))
                    .child(
                        div()
                            .text_color(rgba(color))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(format!("! {}", t("diag.pinTitle"))),
                    )
                    .child(div().text_size(px(small)).child(title.to_string()));
                if let Some(fix) = fix.filter(|f| !f.is_empty()) {
                    banner = banner.child(div().text_size(px(small)).child(fix.to_string()));
                }
                chef_ui::a11y::register(chef_ui::a11y::Registered {
                    id: "diag-pin".into(),
                    role: "alert",
                    name: t("diag.pinTitle"),
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: None,
                    value: Some(title.to_string()),
                    bounds: None,
                });
                main = main.child(banner);
            }

            let overall = overall_of(steps);
            let (glyph, key) = overall_mark(overall);
            let overall_color = match overall {
                Overall::Ok => success,
                Overall::Warn => warn,
                Overall::Fail => colors.danger,
            };
            chef_ui::a11y::register(chef_ui::a11y::Registered {
                id: "diag-overall".into(),
                role: "status",
                name: t(key),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(format!("{overall:?}").to_lowercase()),
                bounds: None,
            });
            // Kết luận chung và nút chép báo cáo cùng một hàng, trên danh sách bước (không phải cuộn).
            let copy_entity = entity.clone();
            let mut copy_side = div().flex().flex_none().items_center().gap(px(8.));
            if self.copied {
                copy_side = copy_side.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("diag.copied")),
                );
            }
            copy_side = copy_side.child(
                Button::new("diag-copy", self.copy_focus.clone())
                    .label(t("diag.copy"))
                    .variant(Variant::Ghost)
                    .size(Size::Sm)
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        copy_entity.update(cx, |me, cx| me.copy_report(cx));
                    }),
            );
            main = main.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_color(rgba(overall_color))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(div().font_weight(gpui::FontWeight::BOLD).child(glyph))
                            .child(t(key)),
                    )
                    .child(copy_side),
            );

            for step in steps {
                let (title, fix) = localized(step, lang);
                let (glyph, word_key) = status_mark(step.status);
                let color = tone(step.status);
                let mut row = div()
                    .flex()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .border_1()
                    .border_color(rgba(if step.status == Status::Fail {
                        colors.danger
                    } else {
                        colors.border
                    }))
                    .rounded(px(8.))
                    .child(
                        div()
                            .w(px(16.))
                            .flex_none()
                            .text_color(rgba(color))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(glyph),
                    );
                let mut body = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(title.to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(small))
                                    .text_color(rgba(color))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(t(word_key)),
                            ),
                    );
                if !step.detail.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(step.detail.clone()),
                    );
                }
                let fix = fix
                    .filter(|f| !f.is_empty())
                    .filter(|_| matches!(step.status, Status::Warn | Status::Fail));
                if let Some(fix) = fix {
                    body = body.child(
                        div()
                            .text_size(px(small))
                            .child(format!("{}: {fix}", t("diag.fix"))),
                    );
                }
                chef_ui::a11y::register(chef_ui::a11y::Registered {
                    id: format!("diag-step-{}", step.id),
                    role: "status",
                    name: title.to_string(),
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: None,
                    value: Some(format!(
                        "{} | {} | {}",
                        format!("{:?}", step.status).to_lowercase(),
                        step.detail,
                        fix.unwrap_or("")
                    )),
                    bounds: None,
                });
                row = row.child(body);
                main = main.child(row);
            }
        }

        let mut tab_order = vec![select_focus];
        if self.steps.is_some() {
            tab_order.push(self.copy_focus.clone());
        }
        let dialog = TaskDialog::new("diag-dialog", t("diag.title"), dark)
            .icon("icons/stethoscope.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("diag.description"))
            .child(main)
            .run_label(t("diag.rerun"))
            .can_run(!self.runner.running && !self.scan_runner.running)
            .tab_order(tab_order);
        wire(dialog, self, cx, |me, cx| me.rerun(cx))
    }
}

/// Mở hộp thoại chẩn đoán. Chỉ `Custom::TokenWizard` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::TokenWizard {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| DiagnoseDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_options_keep_existing_unique_paths_in_order() {
        let data = json!({"os": "windows", "drivers": [
            {"ca": "Viettel-CA", "model": "V6", "path": "C:\\a.dll", "exists": true},
            {"ca": "VNPT-CA", "model": "", "path": "C:\\missing.dll", "exists": false},
            {"ca": "Viettel-CA", "model": "V5", "path": "C:\\a.dll", "exists": true},
            {"ca": "", "model": "", "path": "C:\\b.dll", "exists": true},
            {"ca": "BKAV", "path": "C:\\c.dll", "exists": true},
            {"ca": "X", "model": "Y", "exists": true}
        ]});
        let got = driver_options(&data);
        let labels: Vec<_> = got.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, ["Viettel-CA · V6", "C:\\b.dll", "BKAV"]);
        assert_eq!(got[0].path, "C:\\a.dll");
        assert!(driver_options(&json!({})).is_empty());
    }

    #[test]
    fn diagnose_params_never_carry_a_pin() {
        for params in [diagnose_params(None), diagnose_params(Some("C:\\v6.dll"))] {
            let text = params.to_string().to_lowercase();
            assert!(!text.contains("pin"), "{text}");
        }
        assert_eq!(diagnose_params(None), json!({}));
        assert_eq!(
            diagnose_params(Some("C:\\v6.dll")),
            json!({"modulePath": "C:\\v6.dll"})
        );
    }

    #[test]
    fn found_driver_only_from_a_passing_first_step() {
        let ok = parse_steps(&json!({"steps": [
            {"id": "driver_found", "status": "ok", "detail": " C:\\v6.dll "}]}));
        assert_eq!(found_driver(&ok).as_deref(), Some("C:\\v6.dll"));
        let fail = parse_steps(&json!({"steps": [
            {"id": "driver_found", "status": "fail", "detail": "no candidate driver exists"}]}));
        assert_eq!(found_driver(&fail), None);
    }

    #[test]
    fn every_status_has_a_glyph_besides_color() {
        let glyphs: std::collections::HashSet<_> =
            [Status::Ok, Status::Warn, Status::Fail, Status::Skipped]
                .into_iter()
                .map(|s| status_mark(s).0)
                .collect();
        assert_eq!(glyphs.len(), 4);
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "diag.title",
            "diag.description",
            "diag.running",
            "diag.rerun",
            "diag.copy",
            "diag.copied",
            "diag.fix",
            "diag.pinTitle",
            "diag.overall.ok",
            "diag.overall.warn",
            "diag.overall.fail",
            "diag.status.ok",
            "diag.status.warn",
            "diag.status.fail",
            "diag.status.skipped",
            "diag.driverLabel",
            "diag.noDriver",
            "diag.reportTitle",
            "diag.generatedAt",
            "diag.driverSelect",
            "diag.driverAuto",
            "diag.driversFound_other",
            "diag.driversNone",
            "diag.scanError",
            "diag.error",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
