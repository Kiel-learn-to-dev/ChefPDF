//! Hộp thoại "Nén PDF" viết tay (TASKS_RUST R5.11; FEATURES M1): form `CompressPdfParams` do
//! `SchemaForm` sinh, thêm preset có sẵn và preset tự tạo (`compressPresets` trong settings.json,
//! ghi qua `SettingsPanel`), ước tính dung lượng (`compress.estimate`) và nén theo dung lượng đích
//! (`compress.fitSize`). Chạy phát `ApplyRevision` nên có hoàn tác. Logic thuần ở `compress_model.rs`.

use chef_ui::button::Button;
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::schema_form::{SchemaForm, SchemaFormEvent};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render,
    SharedString, Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::Value;

use crate::compress_model::{
    Form, MAX_PRESET_NAME, NameIssue, Preset, UserPreset, compress_params, percent_saved,
    read_fit_result, read_report, read_user_presets, target_bytes_of, validate_preset_name,
};
use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, text_entity,
    wire,
};
use crate::viewer::Viewer;

const PRESET_SELECT: &str = "compress-preset";
/// Trường mà một preset đặt lại trước khi áp giá trị của nó.
const PRESET_FIELDS: &[&str] = &["preset", "maxImageDpi", "jpegQuality", "removeThumbnails"];
/// Bề rộng cột phụ (ước tính), như `sideWidth={380}` của bản Electron.
const SIDE_WIDTH: f32 = 380.0;
/// Chỉ số của preset có sẵn trong ô chọn (0 là "Tùy chỉnh").
fn builtin_index(preset: Preset) -> usize {
    Preset::BUILTIN
        .iter()
        .position(|p| *p == preset)
        .map_or(0, |i| i + 1)
}

fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_048_576.0)
}

pub struct CompressDialog {
    ctx: ProcessContext,
    form: Entity<SchemaForm>,
    /// 0 là "Tùy chỉnh"; 1..=4 là preset có sẵn; sau đó là preset tự tạo.
    preset: usize,
    user_presets: Vec<UserPreset>,
    name_input: Entity<TextInput>,
    save_focus: FocusHandle,
    delete_focus: FocusHandle,
    preset_issue: Option<String>,
    fit_input: Entity<TextInput>,
    fit_focus: FocusHandle,
    fit_result: Option<String>,
    estimate_focus: FocusHandle,
    estimate: Option<String>,
    /// Tham số form ngay sau lần áp preset gần nhất; form khác giá trị này nghĩa là người dùng sửa tay.
    applied: Option<Value>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for CompressDialog {}

impl ProcessView for CompressDialog {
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

impl CompressDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let root = chef_contracts::ops_schema();
        let dark = ctx.dark;
        let form = cx.new(|cx| {
            SchemaForm::new(&root, "CompressPdfParams", dark, cx)
                .unwrap_or_else(|_| unreachable!("CompressPdfParams có trong ops.schema.json"))
        });
        let width = Width::Xl.px() - 2.0 - 3.0 * chef_theme::shared::SPACE_8 - SIDE_WIDTH;
        form.update(cx, |f, cx| {
            f.set_width(Some(width), cx);
            // Ô chọn preset phía trên đặt trường này; không vẽ lần hai.
            f.hide_fields(&["preset"], cx);
            f.apply_values(PRESET_FIELDS, &compress_params(&Form::default()), cx);
        });
        let applied = form.read(cx).peek(cx).ok();
        let mut subs = vec![
            cx.subscribe(&form, |me: &mut Self, form, _: &SchemaFormEvent, cx| {
                me.form_changed(&form, cx);
            }),
        ];
        let fit_input = text_entity(cx, &mut subs, "5", "");
        let name_input = text_entity(cx, &mut subs, "", t("compress.presetName"));
        let user_presets = ctx
            .settings
            .as_ref()
            .map(|s| read_user_presets(&s.read(cx).compress_presets_raw()))
            .unwrap_or_default();
        Self {
            ctx,
            form,
            preset: builtin_index(Form::default().preset),
            user_presets,
            name_input,
            save_focus: cx.focus_handle(),
            delete_focus: cx.focus_handle(),
            preset_issue: None,
            fit_input,
            fit_focus: cx.focus_handle(),
            fit_result: None,
            estimate_focus: cx.focus_handle(),
            estimate: None,
            applied,
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    /// Form đổi: ước tính và kết quả "nén sao cho" cũ không còn đúng. Người dùng sửa tay (không phải do
    /// áp preset) thì ô chọn về "Tùy chỉnh", như bản Electron.
    fn form_changed(&mut self, form: &Entity<SchemaForm>, cx: &mut Context<Self>) {
        let now = form.read(cx).peek(cx).ok();
        if now != self.applied {
            self.estimate = None;
            self.fit_result = None;
            if self.preset != 0 {
                self.preset = 0;
                self.applied = None;
            }
        }
        cx.notify();
    }

    /// Áp `params` vào form và ghi nhớ kết quả để phân biệt với sửa tay.
    fn apply(&mut self, params: &Value, cx: &mut Context<Self>) {
        self.form
            .update(cx, |f, cx| f.apply_values(PRESET_FIELDS, params, cx));
        self.applied = self.form.read(cx).peek(cx).ok();
        self.estimate = None;
    }

    fn choose_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        self.preset = index;
        self.preset_issue = None;
        self.fit_result = None;
        let params = match index.checked_sub(1) {
            Some(i) if i < Preset::BUILTIN.len() => Some(compress_params(
                &Form::default().with_preset(Preset::BUILTIN[i]),
            )),
            Some(i) => self
                .user_presets
                .get(i - Preset::BUILTIN.len())
                .map(|p| p.params.clone()),
            None => Some(serde_json::json!({ "preset": Preset::Custom.as_str() })),
        };
        if let Some(params) = params {
            if index == 0 {
                // "Tùy chỉnh": giữ các giá trị đang có, chỉ đổi trường preset.
                self.form
                    .update(cx, |f, cx| f.apply_values(&["preset"], &params, cx));
                self.applied = self.form.read(cx).peek(cx).ok();
            } else {
                self.apply(&params, cx);
            }
        }
        cx.notify();
    }

    fn persist(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let list: Vec<(String, Value)> = self
            .user_presets
            .iter()
            .map(|p| (p.name.clone(), p.params.clone()))
            .collect();
        match self.ctx.settings.clone() {
            Some(panel) => panel.update(cx, |p, cx| p.set_compress_presets(&list, cx)),
            None => Ok(()),
        }
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let Ok(params) = self.form.read(cx).peek(cx) else {
            return;
        };
        let raw = self.name_input.read(cx).text().to_string();
        let mut taken: Vec<String> = Preset::BUILTIN
            .iter()
            .flat_map(|p| {
                [
                    p.as_str().to_string(),
                    t(&format!("compress.preset.{}", p.as_str())),
                ]
            })
            .collect();
        taken.extend(self.user_presets.iter().map(|p| p.name.clone()));
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        if let Some(issue) = validate_preset_name(&raw, &taken) {
            let key = match issue {
                NameIssue::Empty => "compress.presetIssue.empty",
                NameIssue::TooLong => "compress.presetIssue.tooLong",
                NameIssue::Duplicate => "compress.presetIssue.duplicate",
            };
            self.preset_issue = Some(t_with(key, &[("max", &MAX_PRESET_NAME.to_string())]));
        } else {
            self.user_presets.push(UserPreset {
                name: raw.trim().to_string(),
                params,
            });
            self.preset_issue = self.persist(cx).err();
            self.preset = Preset::BUILTIN.len() + self.user_presets.len();
            self.name_input.update(cx, |i, cx| i.set_text("", cx));
        }
        cx.notify();
    }

    fn delete_preset(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.preset.checked_sub(Preset::BUILTIN.len() + 1) else {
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
        let text = self.fit_input.read(cx).text().replace(',', ".");
        text.trim().parse::<f64>().ok().and_then(target_bytes_of)
    }

    fn can_work(&self, cx: &App) -> bool {
        !self.runner.running && self.form.read(cx).peek(cx).is_ok()
    }

    /// `compress.estimate`: chạy thử toàn bộ phép nén nên chậm; chỉ chạy khi bấm.
    fn estimate(&mut self, cx: &mut Context<Self>) {
        if !self.can_work(cx) {
            return;
        }
        let Ok(params) = self.form.read(cx).peek(cx) else {
            return;
        };
        self.estimate = Some(t("compress.estimating"));
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "compress.estimate",
            params,
            |me, outcome, cx| {
                me.estimate = match outcome {
                    Ok(ok) => {
                        let report = read_report(&ok.data);
                        Some(t_with(
                            "compress.estimate.line",
                            &[
                                ("before", &mb(report.bytes_before)),
                                ("after", &mb(report.bytes_after)),
                                (
                                    "percent",
                                    &percent_saved(report.bytes_before, report.bytes_after)
                                        .to_string(),
                                ),
                            ],
                        ))
                    }
                    Err(JobFail::Cancelled) => None,
                    Err(JobFail::Failed(message)) => Some(message),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    /// `compress.fitSize`: tìm mức nén đầu tiên đạt dung lượng đích rồi điền vào form.
    fn fit(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target_bytes(cx) else {
            return;
        };
        if !self.can_work(cx) {
            return;
        }
        let Ok(mut params) = self.form.read(cx).peek(cx) else {
            return;
        };
        if let Some(map) = params.as_object_mut() {
            map.insert("targetBytes".into(), target.into());
        }
        let target_mb = self.fit_input.read(cx).text().trim().to_string();
        self.fit_result = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "compress.fitSize",
            params,
            move |me, outcome, cx| {
                match outcome {
                    Ok(ok) => match read_fit_result(&ok.data) {
                        Some(fit) => {
                            let params = compress_params(&fit.form);
                            me.preset = 0;
                            me.apply(&params, cx);
                            let key = if fit.reachable {
                                "compress.fit.done"
                            } else {
                                "compress.fit.unreachable"
                            };
                            me.fit_result = Some(t_with(
                                key,
                                &[("mb", &target_mb), ("size", &mb(fit.estimated_bytes))],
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

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let Some(params) = self.form.update(cx, |f, cx| f.validate(cx)) else {
            return;
        };
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "compress.pdf",
            params,
        });
    }
}

impl Render for CompressDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let mut options: Vec<SharedString> = vec![t("compress.presetCustom").into()];
        options.extend(
            Preset::BUILTIN
                .iter()
                .map(|p| SharedString::from(t(&format!("compress.preset.{}", p.as_str())))),
        );
        options.extend(
            self.user_presets
                .iter()
                .map(|p| SharedString::from(p.name.clone())),
        );
        let select_focus = select::trigger_focus(PRESET_SELECT, window, cx);
        let on_preset = entity.clone();
        let preset_row = div().flex().items_center().w_full().gap(px(8.)).child(
            Select::new(PRESET_SELECT, t("compress.presetCustom"), options)
                .selected(self.preset)
                .dark(dark)
                .on_change(move |index, _, cx| {
                    on_preset.update(cx, |me, cx| me.choose_preset(index, cx));
                }),
        );

        let (on_save, on_delete) = (entity.clone(), entity.clone());
        let can_delete = self.preset > Preset::BUILTIN.len();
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
                        div().flex_1().min_w_0().child(
                            TextField::new(
                                "compress-preset-name",
                                t("compress.presetName"),
                                self.name_input.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        Button::new("compress-preset-save", self.save_focus.clone())
                            .label(t("compress.presetSaveConfirm"))
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                on_save.update(cx, |me, cx| me.save_preset(cx));
                            }),
                    )
                    .child(
                        Button::new("compress-preset-delete", self.delete_focus.clone())
                            .label(t("compress.presetDelete"))
                            .dark(dark)
                            .disabled(!can_delete)
                            .on_click(move |_, _, cx| {
                                on_delete.update(cx, |me, cx| me.delete_preset(cx));
                            }),
                    ),
            )
            .children(self.preset_issue.clone().map(|text| {
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(text)
            }));

        let (on_fit, on_estimate) = (entity.clone(), entity);
        let can_work = self.can_work(cx);
        let can_fit = can_work && self.target_bytes(cx).is_some();
        let tools = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            TextField::new(
                                "compress-fit",
                                t("compress.fitLabel"),
                                self.fit_input.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        Button::new("compress-fit-run", self.fit_focus.clone())
                            .label(t_with(
                                "compress.fitButton",
                                &[("mb", self.fit_input.read(cx).text().trim())],
                            ))
                            .dark(dark)
                            .disabled(!can_fit)
                            .on_click(move |_, _, cx| {
                                on_fit.update(cx, |me, cx| me.fit(cx));
                            }),
                    ),
            )
            .child(div().text_size(px(small)).child(t("compress.fitHint")))
            .children(
                self.fit_result
                    .clone()
                    .map(|text| div().text_size(px(small)).child(text)),
            );
        // Cột phụ: nút ước tính, rồi dòng kết quả (xóa khi đổi thiết lập để không hiện số cũ).
        let estimate = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div().flex().child(
                    Button::new("compress-estimate", self.estimate_focus.clone())
                        .label(t("compress.estimateButton"))
                        .dark(dark)
                        .disabled(!can_work)
                        .on_click(move |_, _, cx| {
                            on_estimate.update(cx, |me, cx| me.estimate(cx));
                        }),
                ),
            )
            .children(
                self.estimate
                    .clone()
                    .map(|text| div().text_size(px(small)).child(text)),
            );

        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(preset_row)
            .child(save_row)
            .child(tools)
            .child(div().w_full().flex().flex_col().child(self.form.clone()));
        let dialog = TaskDialog::new("compress-dialog", t("compress.title"), dark)
            .icon("icons/shrink.svg")
            .size(Width::Xl)
            .side_width(SIDE_WIDTH)
            .return_focus(self.return_to.clone())
            .description(self.ctx.file_name.clone())
            .child(main)
            .estimate(estimate)
            .run_label(t("compress.run"))
            .can_run(!self.runner.running && self.form.read(cx).peek(cx).is_ok())
            .tab_order(vec![
                select_focus,
                self.save_focus.clone(),
                self.delete_focus.clone(),
                self.fit_focus.clone(),
                self.estimate_focus.clone(),
            ]);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại nén. Chỉ `Custom::Compress` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Compress {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| CompressDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_fields_exist_in_the_schema() {
        let root = chef_contracts::ops_schema();
        let schema =
            chef_ui::schema_form::FormSchema::from_definition(&root, "CompressPdfParams").unwrap();
        for field in PRESET_FIELDS {
            assert!(
                schema.fields.iter().any(|f| f.name == *field),
                "thiếu {field}"
            );
        }
    }

    #[test]
    fn every_builtin_preset_has_text_in_both_languages() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for p in Preset::BUILTIN {
                let key = format!("compress.preset.{}", p.as_str());
                assert!(catalog.contains_key(&key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn formats_megabytes_with_one_decimal() {
        assert_eq!(mb(1_572_864), "1.5");
        assert_eq!(mb(0), "0.0");
    }
}
