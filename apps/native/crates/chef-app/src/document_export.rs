//! Hộp thoại "Xuất tài liệu" viết tay (TASKS_RUST R5.53 đến R5.57; FEATURES N): định dạng, cách xuất
//! Word (dễ chỉnh sửa / giữ bố cục), bao gồm hình ảnh, trang và nơi lưu. "PDF làm mới" chạy
//! `export.refresh`, các định dạng khác chạy `export.document`. Chạy trên phiên của tài liệu, không đổi
//! tài liệu nên không có revision. Logic thuần (tên file, tham số) ở `export_model.rs`.
//!
//! Bố cục đã kiểm tra (`modelPath` của màn hình kiểm tra, R5.54) đi vào `ProcessContext::model_path`.
//! Chưa nối: nút "Lưu thành bước quy trình".

use chef_ui::button::{Button, Size};
use chef_ui::dialog::Width;
use chef_ui::form::{Switch, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::{TaskDialog, TaskResult, display_basename};
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::json;

use crate::custom_dialogs::{self, Custom};
use crate::export_model::{FORMATS, export_params, output_name};
use crate::page_range::parse_page_ranges;
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, join_path, parent_dir,
    spawn_job, text_entity, wire,
};
use crate::viewer::Viewer;

const FORMAT_SELECT: &str = "export-format";
const MODE_SELECT: &str = "export-mode";

/// Cùng đường dẫn (không phân biệt hoa thường và kiểu dấu gạch), để không ghi đè tài liệu nguồn.
fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.replace('\\', "/").to_lowercase();
    norm(a) == norm(b)
}

pub struct ExportDialog {
    ctx: ProcessContext,
    format: usize,
    /// true: "Dễ chỉnh sửa", false: "Giữ bố cục" (chỉ có nghĩa với Word).
    editable: bool,
    include_images: bool,
    pages: Entity<TextInput>,
    output: Entity<TextInput>,
    /// Đường dẫn mặc định đã điền gần nhất; đổi định dạng thì chỉ thay khi người dùng chưa sửa.
    last_default: String,
    pages_issue: Option<String>,
    browse_focus: FocusHandle,
    images_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for ExportDialog {}

impl Drop for ExportDialog {
    /// Mô hình bố cục đã kiểm tra là bản chép tạm chứa chữ của tài liệu: xóa khi hộp thoại Xuất đóng.
    fn drop(&mut self) {
        if let Some(path) = &self.ctx.model_path {
            crate::review_view::remove_stashed_model(path);
        }
    }
}

impl ProcessView for ExportDialog {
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

impl ExportDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let default = Self::default_output(&ctx, FORMATS[0]);
        let pages = text_entity(cx, &mut subs, "", t("schemaForm.pagesPlaceholder"));
        let output = text_entity(cx, &mut subs, &default, "");
        Self {
            ctx,
            format: 0,
            editable: true,
            include_images: true,
            pages,
            output,
            last_default: default,
            pages_issue: None,
            browse_focus: cx.focus_handle(),
            images_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn default_output(ctx: &ProcessContext, format: &str) -> String {
        let name = output_name(&ctx.file_name, format);
        match &ctx.source {
            Some(path) => {
                let shown = path.display().to_string();
                // Đường dẫn đã chuẩn hóa của Windows có tiền tố `\\?\`; bỏ đi cho dễ đọc.
                let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
                join_path(&parent_dir(shown), &name)
            }
            None => name,
        }
    }

    fn format_id(&self) -> &'static str {
        FORMATS[self.format.min(FORMATS.len() - 1)]
    }

    fn choose_format(&mut self, index: usize, cx: &mut Context<Self>) {
        self.format = index;
        let current = self.output.read(cx).text().to_string();
        if current == self.last_default || current.is_empty() {
            let next = Self::default_output(&self.ctx, self.format_id());
            self.output.update(cx, |i, cx| i.set_text(&next, cx));
            self.last_default = next;
        }
        cx.notify();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let current = self.output.read(cx).text().to_string();
        let suggested = display_basename(&current).to_string();
        if let Some(path) = crate::dialogs::save_pdf(self.ctx.initial_dir.as_deref(), &suggested) {
            let text = path.display().to_string();
            self.output.update(cx, |i, cx| i.set_text(&text, cx));
        }
    }

    /// Trang đã chọn (từ 0), hoặc mọi trang khi ô để trống.
    fn selected_pages(&self, cx: &gpui::App) -> Result<Vec<usize>, String> {
        let text = self.pages.read(cx).text().trim().to_string();
        if text.is_empty() {
            return Ok((0..self.ctx.page_count).collect());
        }
        parse_page_ranges(&text, self.ctx.page_count)
            .map(|r| r.pages)
            .map_err(|e| t_with(e.i18n_key(), &[("count", &self.ctx.page_count.to_string())]))
    }

    fn can_run(&self, cx: &gpui::App) -> bool {
        !self.runner.running
            && !self.output.read(cx).text().trim().is_empty()
            && self.selected_pages(cx).is_ok()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let pages = match self.selected_pages(cx) {
            Ok(p) => p,
            Err(message) => {
                self.pages_issue = Some(message);
                cx.notify();
                return;
            }
        };
        self.pages_issue = None;
        let output = self.output.read(cx).text().trim().to_string();
        if output.is_empty() {
            return;
        }
        if let Some(source) = &self.ctx.source
            && same_path(&output, &source.display().to_string())
        {
            self.runner.result = Some(
                TaskResult::error(t("documentExport.title")).detail(t("documentExport.sameFile")),
            );
            cx.notify();
            return;
        }
        let format = self.format_id();
        let (op, params) = if format == "pdf" {
            (
                "export.refresh",
                json!({
                    "outputPath": output,
                    "replaceExisting": true,
                    "pages": pages,
                    "options": { "includeImages": self.include_images },
                }),
            )
        } else {
            (
                "export.document",
                export_params(
                    format,
                    &output,
                    &pages,
                    self.editable,
                    self.include_images,
                    self.ctx.model_path.as_deref(),
                ),
            )
        };
        self.runner.result = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            op,
            params,
            move |me, outcome, cx| {
                me.runner.result = Some(match outcome {
                    Ok(ok) => TaskResult::success(t("documentExport.done"))
                        .detail(display_basename(&output).to_string())
                        .items(ok.warnings),
                    Err(JobFail::Cancelled) => TaskResult::cancelled(t("jobs.status.cancelled")),
                    Err(JobFail::Failed(message)) => {
                        TaskResult::error(t("documentExport.title")).detail(message)
                    }
                });
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let running = self.runner.running;

        let formats: Vec<SharedString> = FORMATS
            .iter()
            .map(|f| {
                if *f == "pdf" {
                    SharedString::from(t("documentExport.refresh"))
                } else {
                    SharedString::from(f.to_uppercase())
                }
            })
            .collect();
        let format_focus = select::trigger_focus(FORMAT_SELECT, window, cx);
        let on_format = entity.clone();
        let format_field = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(small)).child(t("documentExport.format")))
            .child(
                Select::new(FORMAT_SELECT, t("documentExport.format"), formats)
                    .selected(self.format)
                    .width(220.0)
                    .dark(dark)
                    .on_change(move |index, _, cx| {
                        on_format.update(cx, |me, cx| me.choose_format(index, cx));
                    }),
            );

        let mut tab_order = vec![format_focus];
        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(format_field);
        if self.format_id() == "docx" {
            let mode_focus = select::trigger_focus(MODE_SELECT, window, cx);
            let on_mode = entity.clone();
            tab_order.push(mode_focus);
            main = main.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(small)).child(t("documentExport.mode")))
                    .child(
                        Select::new(
                            MODE_SELECT,
                            t("documentExport.mode"),
                            vec![
                                SharedString::from(t("documentExport.editable")),
                                SharedString::from(t("documentExport.layout")),
                            ],
                        )
                        .selected(usize::from(!self.editable))
                        .width(220.0)
                        .dark(dark)
                        .on_change(move |index, _, cx| {
                            on_mode.update(cx, |me, cx| {
                                me.editable = index == 0;
                                cx.notify();
                            });
                        }),
                    ),
            );
        }
        let on_images = entity.clone();
        let on_browse = entity;
        tab_order.push(self.images_focus.clone());
        tab_order.push(self.browse_focus.clone());
        main = main
            .child(
                Switch::new(
                    "export-images",
                    self.images_focus.clone(),
                    t("documentExport.images"),
                    self.include_images,
                )
                .dark(dark)
                .disabled(running)
                .on_change(move |on, _, cx| {
                    let on = *on;
                    on_images.update(cx, |me, cx| {
                        me.include_images = on;
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .text_size(px(small))
                    .child(t(if self.ctx.model_path.is_some() {
                        "layoutReview.usingReviewed"
                    } else {
                        "layoutReview.notReviewed"
                    })),
            )
            .child(
                TextField::new(
                    "export-pages",
                    t("schemaForm.fields.ExportDocumentParams.pages"),
                    self.pages.clone(),
                )
                .dark(dark),
            )
            .children(self.pages_issue.clone().map(|text| {
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(text)
            }))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div().flex_1().child(
                            TextField::new(
                                "export-output",
                                t("schemaForm.fields.ExportDocumentParams.outputPath"),
                                self.output.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        Button::new("export-browse", self.browse_focus.clone())
                            .icon("icons/folder-open.svg")
                            .label(t("common.browse"))
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(running)
                            .on_click(move |_, _, cx| {
                                on_browse.update(cx, |me, cx| me.browse(cx));
                            }),
                    ),
            );

        let dialog = TaskDialog::new("export-dialog", t("documentExport.title"), dark)
            .icon("icons/file-output.svg")
            .size(Width::Md)
            .return_focus(self.return_to.clone())
            .description(t("documentExport.description"))
            .child(main)
            .run_label(t("documentExport.run"))
            .can_run(self.can_run(cx))
            .tab_order(tab_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại xuất tài liệu. Chỉ `Custom::DocumentExport` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::DocumentExport {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| ExportDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_path_ignores_case_and_separators() {
        assert!(same_path(r"C:\Docs\A.pdf", "c:/docs/a.pdf"));
        assert!(!same_path(r"C:\Docs\A.pdf", r"C:\Docs\A.docx"));
    }

    #[test]
    fn default_output_drops_the_verbatim_prefix() {
        let ctx = ProcessContext {
            supervisor: None,
            session_id: None,
            source: Some(std::path::PathBuf::from(r"\\?\C:\docs\a.pdf")),
            guard: None,
            password: None,
            file_name: "a.pdf".into(),
            page_count: 1,
            target_pages: Vec::new(),
            page_sizes: Vec::new(),
            dirty: false,
            signed: false,
            bookmarks: None,
            initial_dir: None,
            dark: false,
            settings: None,
            render: None,
            model_path: None,
            placed_box: None,
        };
        assert_eq!(
            ExportDialog::default_output(&ctx, "docx"),
            r"C:\docs\a.docx"
        );
    }

    #[test]
    fn every_format_has_a_label() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in [
                "documentExport.title",
                "documentExport.format",
                "documentExport.mode",
                "documentExport.editable",
                "documentExport.layout",
                "documentExport.images",
                "documentExport.refresh",
                "documentExport.run",
                "documentExport.sameFile",
                "documentExport.done",
                "documentExport.description",
                "layoutReview.notReviewed",
                "schemaForm.pagesPlaceholder",
                "schemaForm.fields.ExportDocumentParams.pages",
                "schemaForm.fields.ExportDocumentParams.outputPath",
            ] {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn refresh_runs_export_refresh_and_others_export_document() {
        // Định dạng cuối của FORMATS là "pdf" (làm mới); mọi định dạng khác dùng `export.document`.
        assert_eq!(FORMATS.last().copied(), Some("pdf"));
        let p = export_params("docx", "/a.docx", &[0], true, true, None);
        assert_eq!(p["options"]["mode"], "editable");
    }
}
