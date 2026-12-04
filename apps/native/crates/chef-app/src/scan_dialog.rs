//! Hộp thoại "Chuyển thành bản scan" viết tay (TASKS_RUST R5.26, R5.27; FEATURES K7–K10).
//!
//! Form `ScanRasterizeParams` do `SchemaForm` sinh (cùng schema với hộp thoại sinh từ schema cũ),
//! thêm hàng chọn preset có sẵn của lõi và cảnh báo mất chữ hiện trước khi chạy. Bấm chạy phát
//! `ApplyRevision` để viewer chạy qua `begin_edit` (có hoàn tác, đối soát revision).
//!
//! Phần logic thuần (form ↔ tham số, tên preset, giới hạn dung lượng) nằm ở `scan_convert.rs`.

use chef_ui::dialog::Width;
use chef_ui::i18n::{t, t_with};
use chef_ui::schema_form::{SchemaForm, SchemaFormEvent};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::process::{Colors, ProcessContext, ProcessEvent, ProcessView, Runner, wire};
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
        let sub = cx.subscribe(&form, |_, _, _: &SchemaFormEvent, cx| cx.notify());
        Self {
            ctx,
            form,
            preset: 0,
            return_to,
            runner: Runner::default(),
            _subs: vec![sub],
        }
    }

    fn choose_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        self.preset = index;
        if let Some((_, _, _, params)) = index
            .checked_sub(1)
            .and_then(|i| builtin_presets().into_iter().nth(i))
        {
            self.form
                .update(cx, |f, cx| f.apply_values(PRESET_FIELDS, &params, cx));
        }
        cx.notify();
    }

    fn can_run(&self, cx: &App) -> bool {
        !self.runner.running && self.form.read(cx).peek(cx).is_ok()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let Some(params) = self.form.update(cx, |f, cx| f.validate(cx)) else {
            return;
        };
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
        let english = chef_ui::i18n::language() == chef_ui::i18n::Lang::En;
        let mut options = vec![t("scan.presetCustom").into()];
        options.extend(
            builtin_presets()
                .into_iter()
                .map(|(_, vi, en, _)| gpui::SharedString::from(if english { en } else { vi })),
        );
        let select_focus = select::trigger_focus(PRESET_SELECT, window, cx);
        let preset_row = div().flex().items_center().gap(px(8.)).child(
            Select::new(PRESET_SELECT, t("scan.presetCustom"), options)
                .selected(self.preset)
                .width(220.0)
                .dark(dark)
                .on_change(move |index, _, cx| {
                    entity.update(cx, |me, cx| me.choose_preset(index, cx));
                }),
        );
        let warning = div()
            .text_size(px(chef_theme::shared::TEXT_SM))
            .text_color(rgba(colors.danger))
            .child(t("scan.warn.text"));
        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(preset_row)
            .child(div().w_full().flex().flex_col().child(self.form.clone()))
            .child(warning);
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
            .tab_order(vec![select_focus]);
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
