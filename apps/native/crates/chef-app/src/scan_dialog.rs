//! Hộp thoại "Chuyển thành bản scan" viết tay (TASKS_RUST R5.26, R5.27; FEATURES K7–K10).
//!
//! Form `ScanRasterizeParams` do `SchemaForm` sinh (cùng schema với hộp thoại sinh từ schema cũ),
//! thêm hàng chọn preset có sẵn của lõi và cảnh báo mất chữ hiện trước khi chạy. Bấm chạy phát
//! `ApplyRevision` để viewer chạy qua `begin_edit` (có hoàn tác, đối soát revision).
//!
//! Phần logic thuần (form ↔ tham số, tên preset, giới hạn dung lượng) nằm ở `scan_convert.rs`.

use chef_ui::button::{Button, Size};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::schema_form::{SchemaForm, SchemaFormEvent};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, format_bytes, spawn_job,
    text_entity, wire,
};
use crate::scan_convert::{
    DurationUnit, EFFECT_TOGGLES, MAX_PRESET_NAME, PresetNameIssue, apply_effect_toggles,
    duration_parts, parse_fit, parse_megabytes, validate_preset_name, warning_key,
};
use crate::viewer::Viewer;

const PRESET_SELECT: &str = "scan-preset";
/// Trường của `ScanRasterizeParams` mà một preset đặt lại trước khi áp giá trị của nó.
const PRESET_FIELDS: &[&str] = &[
    "dpi",
    "color",
    "jpegQuality",
    "threshold",
    "dithering",
    "effectsPreset",
];

/// Preset có sẵn của lõi (`core/chef_core/ops/scan_presets.py`): (tên, nhãn vi, nhãn en, tham số).
fn builtin_presets() -> [(&'static str, &'static str, &'static str, Value); 5] {
    [
        (
            "email-light",
            "Nhẹ để gửi email",
            "Light for email",
            json!({"dpi": 150, "color": "gray", "jpegQuality": 60}),
        ),
        (
            "archive",
            "Lưu trữ",
            "Archive",
            json!({"dpi": 300, "color": "color", "jpegQuality": 80}),
        ),
        (
            "fax-bw",
            "Fax đen trắng",
            "Black and white fax",
            json!({"dpi": 200, "color": "bw", "dithering": false, "threshold": 140}),
        ),
        (
            "photocopy",
            "Bản photocopy",
            "Photocopy",
            json!({"dpi": 200, "color": "gray", "effectsPreset": "photocopy"}),
        ),
        (
            "old-document",
            "Tài liệu cũ",
            "Old document",
            json!({"dpi": 200, "color": "color", "effectsPreset": "old-paper"}),
        ),
    ]
}

pub struct ScanDialog {
    ctx: ProcessContext,
    form: Entity<SchemaForm>,
    /// 0 là "Tùy chỉnh"; i ≥ 1 là preset có sẵn thứ i-1.
    preset: usize,
    /// Dung lượng đích (MB) của "Nén sao cho file ≤".
    /// Preset tự tạo, đọc từ settings.json lúc mở và sau mỗi lần lưu/xóa.
    user_presets: Vec<(String, Value)>,
    name_input: Entity<TextInput>,
    save_focus: FocusHandle,
    delete_focus: FocusHandle,
    preset_issue: Option<String>,
    fit_input: Entity<TextInput>,
    /// Số thứ tự lần chỉnh gần nhất: ước tính tự chạy sau khi ngừng chỉnh 400 ms (R5.25).
    edit_seq: u64,
    /// Chỉnh xong lúc lõi đang bận ước tính: chạy lại khi lần đó dứt.
    estimate_stale: bool,
    /// Hiệu ứng bật tắt riêng (R5.24), theo thứ tự `EFFECT_TOGGLES`.
    fx: [bool; 6],
    fx_focus: Vec<FocusHandle>,
    fit_focus: FocusHandle,
    preview_focus: FocusHandle,
    /// Ước tính dung lượng/thời gian từ `scan.preview` (chưa có ảnh so sánh).
    estimate: Option<String>,
    /// Cảnh báo mất dữ liệu do lõi báo; rỗng khi chưa ước tính (hiện cảnh báo mất chữ mặc định).
    loss_warnings: Vec<String>,
    fit_result: Option<String>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for ScanDialog {}

impl ProcessView for ScanDialog {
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

impl ScanDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let root = chef_contracts::ops_schema();
        let dark = ctx.dark;
        let form = cx.new(|cx| {
            SchemaForm::new(&root, "ScanRasterizeParams", dark, cx)
                .unwrap_or_else(|_| unreachable!("ScanRasterizeParams có trong ops.schema.json"))
        });
        let width = Width::Md.px() - 2.0 - 2.0 * chef_theme::shared::SPACE_8;
        let pages = crate::op_dialog::selected_pages_text(&ctx.target_pages, ctx.page_count);
        form.update(cx, |f, cx| {
            f.set_width(Some(width), cx);
            if let Some(text) = &pages {
                f.set_text("pages", text, cx);
            }
            let out = crate::op_dialog::default_output(
                ctx.source.as_deref().and_then(|p| p.to_str()),
                "-scan",
                "pdf",
            );
            if !out.is_empty() {
                f.set_text("outputPath", &out, cx);
            }
        });
        let mut subs = vec![cx.subscribe(&form, |me, _, _: &SchemaFormEvent, cx| {
            me.schedule_estimate(cx);
            cx.notify();
        })];
        let fit_input = text_entity(cx, &mut subs, "5", "");
        let name_input = text_entity(cx, &mut subs, "", t("scan.presetName"));
        let user_presets = ctx
            .settings
            .as_ref()
            .map(|s| s.read(cx).scan_presets())
            .unwrap_or_default();
        Self {
            ctx,
            form,
            preset: 0,
            user_presets,
            name_input,
            save_focus: cx.focus_handle(),
            delete_focus: cx.focus_handle(),
            preset_issue: None,
            fit_input,
            edit_seq: 0,
            estimate_stale: false,
            fx: [false; 6],
            fx_focus: (0..6).map(|_| cx.focus_handle()).collect(),
            fit_focus: cx.focus_handle(),
            preview_focus: cx.focus_handle(),
            estimate: None,
            loss_warnings: Vec::new(),
            fit_result: None,
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn choose_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        self.preset = index;
        self.preset_issue = None;
        let builtin = builtin_presets();
        let params = match index.checked_sub(1) {
            Some(i) if i < builtin.len() => Some(builtin[i].3.clone()),
            Some(i) => self
                .user_presets
                .get(i - builtin.len())
                .map(|(_, p)| p.clone()),
            None => None,
        };
        if let Some(params) = params {
            self.form
                .update(cx, |f, cx| f.apply_values(PRESET_FIELDS, &params, cx));
        }
        cx.notify();
    }

    /// Tham số một preset tự tạo lưu: mọi thứ trừ trang và đường dẫn (thuộc về tài liệu).
    fn preset_params(&self, cx: &App) -> Option<Value> {
        let mut params = self.form.read(cx).peek(cx).ok()?;
        apply_effect_toggles(&mut params, &self.fx);
        let map = params.as_object_mut()?;
        map.remove("pages");
        map.remove("outputPath");
        Some(params)
    }

    fn persist(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        match self.ctx.settings.clone() {
            Some(panel) => panel.update(cx, |p, cx| p.set_scan_presets(&self.user_presets, cx)),
            None => Ok(()),
        }
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let Some(params) = self.preset_params(cx) else {
            return;
        };
        let raw = self.name_input.read(cx).text().to_string();
        let mut taken: Vec<&str> = Vec::new();
        let builtin = builtin_presets();
        for (name, vi, en, _) in &builtin {
            taken.extend([*name, *vi, *en]);
        }
        taken.extend(self.user_presets.iter().map(|(n, _)| n.as_str()));
        match validate_preset_name(&raw, &taken) {
            Err(issue) => {
                let key = match issue {
                    PresetNameIssue::Empty => "scan.presetIssue.empty",
                    PresetNameIssue::TooLong => "scan.presetIssue.tooLong",
                    PresetNameIssue::Duplicate => "scan.presetIssue.duplicate",
                };
                self.preset_issue = Some(t_with(key, &[("max", &MAX_PRESET_NAME.to_string())]));
            }
            Ok(name) => {
                self.user_presets.push((name, params));
                self.preset_issue = self.persist(cx).err();
                self.preset = builtin.len() + self.user_presets.len();
                self.name_input.update(cx, |i, cx| i.set_text("", cx));
            }
        }
        cx.notify();
    }

    fn delete_preset(&mut self, cx: &mut Context<Self>) {
        let first_user = builtin_presets().len() + 1;
        let Some(i) = self.preset.checked_sub(first_user) else {
            return;
        };
        if i < self.user_presets.len() {
            self.user_presets.remove(i);
            self.preset = 0;
            self.preset_issue = self.persist(cx).err();
        }
        cx.notify();
    }

    fn target_bytes(&self, cx: &App) -> Option<u64> {
        parse_megabytes(self.fit_input.read(cx).text())
    }

    fn can_fit(&self, cx: &App) -> bool {
        !self.runner.running
            && self.target_bytes(cx).is_some()
            && self.form.read(cx).peek(cx).is_ok()
    }

    /// R5.27: dò dpi và chất lượng để file kết quả không vượt dung lượng đích (`scan.fitSize`).
    fn fit(&mut self, cx: &mut Context<Self>) {
        if !self.can_fit(cx) {
            return;
        }
        let Some(target) = self.target_bytes(cx) else {
            return;
        };
        let Ok(mut params) = self.form.read(cx).peek(cx) else {
            return;
        };
        apply_effect_toggles(&mut params, &self.fx);
        if let Some(map) = params.as_object_mut() {
            map.remove("outputPath");
            map.insert("targetBytes".into(), json!(target));
        }
        let mb = self.fit_input.read(cx).text().trim().to_string();
        self.fit_result = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "scan.fitSize",
            params,
            move |me, outcome, cx| {
                match outcome {
                    Ok(ok) => match parse_fit(&ok.data) {
                        Some(fit) => {
                            me.form
                                .update(cx, |f, cx| f.apply_values(PRESET_FIELDS, &fit.params, cx));
                            me.preset = 0;
                            let key = if fit.reachable {
                                "scan.fit.done"
                            } else {
                                "scan.fit.unreachable"
                            };
                            let dpi = fit
                                .params
                                .get("dpi")
                                .and_then(Value::as_i64)
                                .map_or("–".into(), |v| v.to_string());
                            let quality = fit
                                .params
                                .get("jpegQuality")
                                .and_then(Value::as_i64)
                                .map_or("–".into(), |v| v.to_string());
                            me.fit_result = Some(t_with(
                                key,
                                &[
                                    ("mb", &mb),
                                    ("dpi", &dpi),
                                    ("quality", &quality),
                                    ("size", &format_bytes(fit.estimated_bytes)),
                                ],
                            ));
                        }
                        None => me.fit_result = Some(t("errors.INTERNAL")),
                    },
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.fit_result = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Đặt lịch ước tính lại sau 400 ms kể từ lần chỉnh cuối (debounce; bản mới nhất thắng). Chỉ chạy
    /// khi người dùng đã xin ước tính ít nhất một lần.
    fn schedule_estimate(&mut self, cx: &mut Context<Self>) {
        self.edit_seq += 1;
        let seq = self.edit_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::scan_preview::DEBOUNCE_MS,
                ))
                .await;
            let _ = this.update(cx, |me, cx| {
                if me.edit_seq == seq && me.estimate.is_some() {
                    me.estimate(cx);
                }
            });
        })
        .detach();
    }

    /// Chạy `scan.preview` trên trang đầu để ước tính dung lượng, thời gian và lấy cảnh báo mất dữ liệu.
    fn estimate(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            self.estimate_stale = true;
            return;
        }
        self.estimate_stale = false;
        let Ok(mut params) = self.form.read(cx).peek(cx) else {
            return;
        };
        apply_effect_toggles(&mut params, &self.fx);
        let first = params
            .get("pages")
            .and_then(Value::as_array)
            .and_then(|p| p.first().cloned())
            .unwrap_or(json!(0));
        if let Some(map) = params.as_object_mut() {
            map.remove("outputPath");
            map.insert("samplePages".into(), json!([first]));
        }
        self.estimate = Some(t("scan.estimating"));
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "scan.preview",
            params,
            move |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let est = ok.data.get("estimate");
                        let bytes = est
                            .and_then(|e| e.get("estimatedBytes"))
                            .and_then(Value::as_u64);
                        let secs = est
                            .and_then(|e| e.get("estimatedSeconds"))
                            .and_then(Value::as_f64);
                        me.estimate = match (bytes, secs) {
                            (Some(bytes), Some(secs)) => {
                                let (unit, value) = duration_parts(secs);
                                let key = match unit {
                                    DurationUnit::Seconds => "scan.durationSeconds",
                                    DurationUnit::Minutes => "scan.durationMinutes",
                                };
                                let time = t_with(key, &[("value", &value.to_string())]);
                                Some(t_with(
                                    "scan.estimateValue",
                                    &[("size", &format_bytes(bytes)), ("time", &time)],
                                ))
                            }
                            _ => None,
                        };
                        me.loss_warnings = est
                            .and_then(|e| e.get("lossWarnings"))
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(|m| warning_key(m).map_or_else(|| m.to_string(), t))
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                    Err(JobFail::Cancelled) => me.estimate = None,
                    Err(JobFail::Failed(message)) => me.estimate = Some(message),
                }
                if me.estimate_stale {
                    me.estimate_stale = false;
                    me.schedule_estimate(cx);
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn can_run(&self, cx: &App) -> bool {
        !self.runner.running && self.form.read(cx).peek(cx).is_ok()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let Some(mut params) = self.form.update(cx, |f, cx| f.validate(cx)) else {
            return;
        };
        apply_effect_toggles(&mut params, &self.fx);
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "scan.rasterize",
            params,
        });
    }
}

impl Render for ScanDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let entity_for_fit = entity.clone();
        let entity_for_presets = entity.clone();
        let english = chef_ui::i18n::language() == chef_ui::i18n::Lang::En;
        let mut options = vec![t("scan.presetCustom").into()];
        options.extend(
            builtin_presets()
                .into_iter()
                .map(|(_, vi, en, _)| gpui::SharedString::from(if english { en } else { vi })),
        );
        options.extend(
            self.user_presets
                .iter()
                .map(|(n, _)| gpui::SharedString::from(n.clone())),
        );
        let select_focus = select::trigger_focus(PRESET_SELECT, window, cx);
        let preset_row = div().flex().items_center().gap(px(8.)).child(
            Select::new(PRESET_SELECT, t("scan.presetCustom"), options)
                .selected(self.preset)
                .width(220.0)
                .dark(dark)
                .on_change(move |index, _, cx| {
                    entity_for_presets.update(cx, |me, cx| me.choose_preset(index, cx));
                }),
        );
        let warnings: Vec<String> = if self.loss_warnings.is_empty() {
            vec![t("scan.warn.text")]
        } else {
            self.loss_warnings.clone()
        };
        chef_ui::a11y::register(chef_ui::a11y::Registered {
            id: "scan-warning".into(),
            role: "alert",
            name: t("scan.title"),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(warnings.join(" ")),
            bounds: None,
        });
        let warning = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(warnings.into_iter().map(|w| {
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgba(colors.danger))
                    .child(w)
            }));
        let save_entity = entity.clone();
        let delete_entity = entity.clone();
        let can_delete = self.preset > builtin_presets().len();
        let save_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div().w(px(160.)).child(
                            TextField::new(
                                "scan-preset-name",
                                t("scan.presetName"),
                                self.name_input.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        Button::new("scan-preset-save", self.save_focus.clone())
                            .label(t("scan.presetSaveConfirm"))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                save_entity.update(cx, |me, cx| me.save_preset(cx));
                            }),
                    )
                    .child(
                        Button::new("scan-preset-delete", self.delete_focus.clone())
                            .label(t("scan.presetDelete"))
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(!can_delete)
                            .on_click(move |_, _, cx| {
                                delete_entity.update(cx, |me, cx| me.delete_preset(cx));
                            }),
                    ),
            )
            .children(self.preset_issue.clone().map(|text| {
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgba(colors.danger))
                    .child(text)
            }));
        let preview_entity = entity.clone();
        let fit_entity = entity_for_fit;
        let fit_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div().w(px(160.)).child(
                            TextField::new("scan-fit", t("scan.fitLabel"), self.fit_input.clone())
                                .dark(dark),
                        ),
                    )
                    .child(
                        Button::new("scan-fit-run", self.fit_focus.clone())
                            .label(t("scan.fitRun"))
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(!self.can_fit(cx))
                            .on_click(move |_, _, cx| {
                                fit_entity.update(cx, |me, cx| me.fit(cx));
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .child(t("scan.fitHint")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("scan-estimate", self.preview_focus.clone())
                            .label(t("scan.previewTitle"))
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(self.runner.running || self.form.read(cx).peek(cx).is_err())
                            .on_click(move |_, _, cx| {
                                preview_entity.update(cx, |me, cx| me.estimate(cx));
                            }),
                    )
                    .children(
                        self.estimate.clone().map(|text| {
                            div().text_size(px(chef_theme::shared::TEXT_SM)).child(text)
                        }),
                    ),
            )
            .children(
                self.fit_result
                    .clone()
                    .map(|text| div().text_size(px(chef_theme::shared::TEXT_SM)).child(text)),
            );
        for (id, text) in [
            ("scan-estimate-text", self.estimate.clone()),
            ("scan-fit-result", self.fit_result.clone()),
        ] {
            if let Some(text) = text {
                chef_ui::a11y::register(chef_ui::a11y::Registered {
                    id: id.into(),
                    role: "status",
                    name: text.clone(),
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: None,
                    value: Some(text),
                    bounds: None,
                });
            }
        }
        let fx_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .child(t("scan.fx.title")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(16.))
                    .gap_y(px(6.))
                    .children(EFFECT_TOGGLES.iter().enumerate().map(|(i, (_, _, label))| {
                        let target = entity.clone();
                        Checkbox::new(
                            gpui::SharedString::from(format!("scan-fx-{i}")),
                            self.fx_focus[i].clone(),
                            t(label),
                            if self.fx[i] {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                        )
                        .dark(dark)
                        .on_change(move |state, _, cx| {
                            let on = *state == CheckState::Checked;
                            target.update(cx, |me, cx| {
                                me.fx[i] = on;
                                me.preset = 0;
                                me.schedule_estimate(cx);
                                cx.notify();
                            });
                        })
                    })),
            );
        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(preset_row)
            .child(fx_row)
            .child(save_row)
            .child(fit_row)
            .child(warning)
            .child(div().w_full().flex().flex_col().child(self.form.clone()));
        let mut tab_order = vec![select_focus];
        tab_order.extend(self.fx_focus.iter().cloned());
        tab_order.extend([
            self.save_focus.clone(),
            self.delete_focus.clone(),
            self.fit_focus.clone(),
            self.preview_focus.clone(),
        ]);
        let dialog = TaskDialog::new("scan-dialog", t("scan.title"), dark)
            .icon("icons/scan-line.svg")
            .size(Width::Md)
            .return_focus(self.return_to.clone())
            .description(t_with(
                "scan.description",
                &[
                    ("name", &self.ctx.file_name),
                    ("count", &self.ctx.page_count.to_string()),
                ],
            ))
            .child(main)
            .run_label(t("scan.run"))
            .can_run(self.can_run(cx))
            .tab_order(tab_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại scan. Chỉ `Custom::Scan` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Scan {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| ScanDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_match_the_core() {
        let py = include_str!("../../../../../core/chef_core/ops/scan_presets.py");
        for (name, vi, en, params) in builtin_presets() {
            assert!(py.contains(&format!("name=\"{name}\"")), "lõi thiếu {name}");
            assert!(
                py.contains(&format!("label_vi=\"{vi}\"")),
                "{name}: nhãn vi"
            );
            assert!(
                py.contains(&format!("label_en=\"{en}\"")),
                "{name}: nhãn en"
            );
            let dpi = params["dpi"].as_i64().unwrap();
            assert!(py.contains(&format!("\"dpi\": {dpi}")), "{name}: dpi");
        }
    }

    #[test]
    fn preset_fields_exist_in_the_schema() {
        let root = chef_contracts::ops_schema();
        let schema =
            chef_ui::schema_form::FormSchema::from_definition(&root, "ScanRasterizeParams")
                .unwrap();
        for field in PRESET_FIELDS {
            assert!(
                schema.fields.iter().any(|f| f.name == *field),
                "thiếu {field}"
            );
        }
    }
}
