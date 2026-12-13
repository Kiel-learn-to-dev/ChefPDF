//! Trình tạo quy trình viết tay (TASKS_RUST R5.61; FEATURES O1): thêm, bớt, đổi thứ tự bước, sửa
//! tham số từng bước (JSON), tên và cách lưu đầu ra, kiểm tra bằng `workflow.validate`, lưu và mở file
//! JSON giống bản Electron (giữ nguyên mọi trường lạ của file). Chạy quy trình trên nhiều file thuộc
//! R5.62 (hộp thoại lô). Logic thuần ở `workflow_model.rs`. Chỉ `Custom::Workflow` do module này xử lý.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::t;
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Window,
    div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, text_entity,
    wire,
};
use crate::viewer::Viewer;
use crate::workflow_model::{
    RunReport, create_workflow, format_workflow_json, move_step, parse_workflow_json,
    read_run_report, read_validation, remove_step,
};

const MODES: [(&str, &str); 3] = [
    ("suffix", "workflow.modeSuffix"),
    ("folder", "workflow.modeFolder"),
    ("overwrite", "workflow.modeOverwrite"),
];

pub struct WorkflowEditor {
    ctx: ProcessContext,
    flow: Value,
    name: Entity<TextInput>,
    add_op: Entity<TextInput>,
    params: Entity<TextInput>,
    suffix: Entity<TextInput>,
    selected: Option<usize>,
    status: Option<(String, bool)>,
    stamp: u64,
    new_focus: FocusHandle,
    open_focus: FocusHandle,
    save_focus: FocusHandle,
    samples_focus: FocusHandle,
    files: Vec<String>,
    report: Option<RunReport>,
    files_focus: FocusHandle,
    validate_focus: FocusHandle,
    file_del_focus: Vec<FocusHandle>,
    sample_focus: Vec<FocusHandle>,
    samples: Option<Vec<(String, Value)>>,
    show_samples: bool,
    add_focus: FocusHandle,
    mode_focus: Vec<FocusHandle>,
    step_focus: Vec<[FocusHandle; 4]>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for WorkflowEditor {}

impl ProcessView for WorkflowEditor {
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

impl WorkflowEditor {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let flow = create_workflow("1", None);
        let name = text_entity(cx, &mut subs, "", t("workflow.name"));
        name.update(cx, |i, cx| i.set_text("Quy trình mới", cx));
        let add_op = text_entity(cx, &mut subs, "", t("workflow.operation"));
        let params = text_entity(cx, &mut subs, "", "{}");
        let suffix = text_entity(cx, &mut subs, "_da-xu-ly", t("workflow.suffix"));
        Self {
            ctx,
            flow,
            name,
            add_op,
            params,
            suffix,
            selected: None,
            status: None,
            stamp: 1,
            new_focus: cx.focus_handle(),
            open_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            samples_focus: cx.focus_handle(),
            files: Vec::new(),
            report: None,
            files_focus: cx.focus_handle(),
            validate_focus: cx.focus_handle(),
            file_del_focus: Vec::new(),
            sample_focus: Vec::new(),
            samples: None,
            show_samples: false,
            add_focus: cx.focus_handle(),
            mode_focus: MODES.iter().map(|_| cx.focus_handle()).collect(),
            step_focus: Vec::new(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn steps(&self) -> Vec<Value> {
        self.flow
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn set_steps(&mut self, steps: Vec<Value>, cx: &mut Context<Self>) {
        self.flow["steps"] = Value::Array(steps);
        self.refresh_focus(cx);
        cx.notify();
    }

    fn refresh_focus(&mut self, cx: &mut Context<Self>) {
        let n = self.steps().len();
        while self.step_focus.len() < n {
            self.step_focus.push([
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ]);
        }
        self.step_focus.truncate(n);
    }

    /// Ghi tên, hậu tố và tham số đang gõ vào `flow`. Trả lỗi khi tham số không phải JSON đối tượng.
    fn sync(&mut self, cx: &mut Context<Self>) -> Result<(), ()> {
        let name = self.name.read(cx).text().trim().to_string();
        if !name.is_empty() {
            self.flow["name"] = name.into();
        }
        let suffix = self.suffix.read(cx).text().to_string();
        if self.flow.get("output").is_none_or(|o| !o.is_object()) {
            self.flow["output"] = json!({"mode": "suffix"});
        }
        self.flow["output"]["suffix"] = suffix.into();
        if let Some(index) = self.selected {
            let text = self.params.read(cx).text().to_string();
            let parsed: Option<Value> = if text.trim().is_empty() {
                Some(json!({}))
            } else {
                serde_json::from_str(&text).ok().filter(Value::is_object)
            };
            match parsed {
                Some(p) => {
                    if let Some(step) = self
                        .flow
                        .get_mut("steps")
                        .and_then(Value::as_array_mut)
                        .and_then(|a| a.get_mut(index))
                    {
                        step["params"] = p;
                    }
                }
                None => {
                    self.status = Some((t("workflow.jsonError"), true));
                    cx.notify();
                    return Err(());
                }
            }
        }
        Ok(())
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.sync(cx).is_err() {
            return;
        }
        self.selected = Some(index);
        let text = self
            .steps()
            .get(index)
            .and_then(|s| s.get("params"))
            .map(|p| serde_json::to_string(p).unwrap_or_default())
            .unwrap_or_else(|| "{}".into());
        self.params.update(cx, |i, cx| i.set_text(&text, cx));
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        if self.sync(cx).is_err() {
            return;
        }
        let op = self.add_op.read(cx).text().trim().to_string();
        if op.is_empty() {
            return;
        }
        let mut steps = self.steps();
        steps.push(json!({"op": op, "params": {}}));
        let index = steps.len() - 1;
        self.set_steps(steps, cx);
        self.add_op.update(cx, |i, cx| i.set_text("", cx));
        self.select(index, cx);
    }

    fn move_by(&mut self, index: usize, delta: i32, cx: &mut Context<Self>) {
        if self.sync(cx).is_err() {
            return;
        }
        let steps = move_step(&self.steps(), index, delta);
        let target = (index as i64 + delta as i64).clamp(0, steps.len() as i64 - 1) as usize;
        self.set_steps(steps, cx);
        self.selected = self.selected.map(|s| if s == index { target } else { s });
    }

    fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.sync(cx).is_err() {
            return;
        }
        let steps = remove_step(&self.steps(), index);
        self.selected = None;
        self.set_steps(steps, cx);
    }

    fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        if self.flow.get("output").is_none_or(|o| !o.is_object()) {
            self.flow["output"] = json!({});
        }
        self.flow["output"]["mode"] = mode.into();
        cx.notify();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.stamp += 1;
        self.flow = create_workflow(&self.stamp.to_string(), None);
        self.selected = None;
        self.status = None;
        self.name
            .update(cx, |i, cx| i.set_text("Quy trình mới", cx));
        self.suffix.update(cx, |i, cx| i.set_text("_da-xu-ly", cx));
        self.refresh_focus(cx);
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(path) = crate::dialogs::open_json(self.ctx.initial_dir.as_deref()) else {
            return;
        };
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse_workflow_json(&text).ok())
            .filter(|v| v.get("steps").is_none_or(Value::is_array));
        let Some(flow) = loaded else {
            self.status = Some((t("workflow.loadFailed"), true));
            cx.notify();
            return;
        };
        self.apply_flow(flow, cx);
    }

    /// Đặt `flow` làm quy trình đang sửa và đồng bộ ô tên, hậu tố.
    fn apply_flow(&mut self, flow: Value, cx: &mut Context<Self>) {
        self.flow = flow;
        if self.flow.get("steps").is_none() {
            self.flow["steps"] = json!([]);
        }
        self.selected = None;
        self.status = None;
        let name = self
            .flow
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let suffix = self
            .flow
            .pointer("/output/suffix")
            .and_then(Value::as_str)
            .unwrap_or("_da-xu-ly")
            .to_string();
        self.name.update(cx, |i, cx| i.set_text(&name, cx));
        self.suffix.update(cx, |i, cx| i.set_text(&suffix, cx));
        self.refresh_focus(cx);
        cx.notify();
    }

    /// Bật tắt danh sách quy trình mẫu; lần đầu gọi `workflow.samples` của lõi.
    fn toggle_samples(&mut self, cx: &mut Context<Self>) {
        self.show_samples = !self.show_samples;
        cx.notify();
        if !self.show_samples || self.samples.is_some() || self.runner.running {
            return;
        }
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "workflow.samples",
            json!({}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let items = ok
                            .data
                            .get("samples")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|s| {
                                        let flow = s.get("workflow")?.clone();
                                        let name = s.get("name")?.as_str()?.to_string();
                                        Some((name, flow))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        me.samples = Some(items);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(_)) => {
                        me.show_samples = false;
                        me.status = Some((t("workflow.samplesFailed"), true));
                    }
                }
                cx.notify();
            },
        );
    }

    fn use_sample(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(flow) = self
            .samples
            .as_ref()
            .and_then(|s| s.get(index))
            .map(|(_, f)| f.clone())
        else {
            return;
        };
        self.show_samples = false;
        self.apply_flow(flow, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.sync(cx).is_err() {
            return;
        }
        let id = self
            .flow
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("workflow")
            .to_string();
        let Some(path) =
            crate::dialogs::save_json(self.ctx.initial_dir.as_deref(), &format!("{id}.json"))
        else {
            return;
        };
        match std::fs::write(&path, format_workflow_json(&self.flow)) {
            Ok(()) => self.status = Some((t("workflow.save"), false)),
            Err(_) => self.status = Some((t("workflow.saveFailed"), true)),
        }
        cx.notify();
    }

    fn choose_files(&mut self, cx: &mut Context<Self>) {
        for path in crate::dialogs::open_pdfs(self.ctx.initial_dir.as_deref()) {
            let path = path.to_string_lossy().to_string();
            if !self.files.contains(&path) {
                self.files.push(path);
            }
        }
        self.report = None;
        cx.notify();
    }

    fn remove_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.files.len() {
            self.files.remove(index);
            self.report = None;
            cx.notify();
        }
    }

    /// `workflow.run` trên các PDF đã chọn. Lõi chạy từng file, file lỗi không dừng lô; hủy bằng nút
    /// dừng của hộp thoại.
    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.sync(cx).is_err() {
            return;
        }
        if self.steps().is_empty() {
            self.status = Some((t("workflow.noSteps"), true));
            cx.notify();
            return;
        }
        if self.files.is_empty() {
            self.status = Some((t("workflow.noFiles"), true));
            cx.notify();
            return;
        }
        self.status = None;
        self.report = None;
        let ctx = self.ctx.clone();
        let files: Vec<Value> = self.files.iter().map(|p| json!({ "path": p })).collect();
        let params = json!({ "workflow": self.flow, "files": files });
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "workflow.run",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => me.report = Some(read_run_report(&ok.data)),
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.status = Some((message, true)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// `workflow.validate`: kết quả hiện ở dòng trạng thái.
    fn validate(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.sync(cx).is_err() {
            return;
        }
        if self.steps().is_empty() {
            self.status = Some((t("workflow.noSteps"), true));
            cx.notify();
            return;
        }
        let ctx = self.ctx.clone();
        let params = json!({ "workflow": self.flow });
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "workflow.validate",
            params,
            |me, outcome, cx| {
                me.status = Some(match outcome {
                    Ok(ok) if read_validation(&ok.data).valid => (t("workflow.valid"), false),
                    Ok(_) => (t("workflow.invalid"), true),
                    Err(JobFail::Cancelled) => return,
                    Err(JobFail::Failed(message)) => (message, true),
                });
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for WorkflowEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_focus(cx);
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let steps = self.steps();
        let mode = self
            .flow
            .pointer("/output/mode")
            .and_then(Value::as_str)
            .unwrap_or("suffix")
            .to_string();

        let toolbar = {
            let (a, b, c, d, v) = (
                entity.clone(),
                entity.clone(),
                entity.clone(),
                entity.clone(),
                entity.clone(),
            );
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::new("wf-new", self.new_focus.clone())
                        .label(t("workflow.new"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| a.update(cx, |me, cx| me.reset(cx))),
                )
                .child(
                    Button::new("wf-open", self.open_focus.clone())
                        .label(t("workflow.load"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| b.update(cx, |me, cx| me.load(cx))),
                )
                .child(
                    Button::new("wf-save", self.save_focus.clone())
                        .label(t("workflow.save"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| c.update(cx, |me, cx| me.save(cx))),
                )
                .child(
                    Button::new("wf-validate", self.validate_focus.clone())
                        .label(t("workflow.validate"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| v.update(cx, |me, cx| me.validate(cx))),
                )
                .child(
                    Button::new("wf-samples", self.samples_focus.clone())
                        .label(t("workflow.sample"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| d.update(cx, |me, cx| me.toggle_samples(cx))),
                )
        };

        let sample_count = self.samples.as_ref().map_or(0, Vec::len);
        while self.sample_focus.len() < sample_count {
            self.sample_focus.push(cx.focus_handle());
        }
        let mut picker = div().flex().flex_wrap().gap(px(6.));
        if self.show_samples {
            match &self.samples {
                None => {
                    picker = picker.child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child("…"),
                    );
                }
                Some(items) => {
                    for (index, (name, _)) in items.iter().enumerate() {
                        let on = entity.clone();
                        picker = picker.child(
                            Button::new(
                                format!("wf-sample-{index}"),
                                self.sample_focus[index].clone(),
                            )
                            .label(name.clone())
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                on.update(cx, |me, cx| me.use_sample(index, cx))
                            }),
                        );
                    }
                }
            }
        }

        let mut list = div().flex().flex_col().gap(px(6.));
        list = list.child(div().text_size(px(small)).child(t("workflow.steps")));
        if steps.is_empty() {
            list = list.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("workflow.noSteps")),
            );
        }
        for (index, step) in steps.iter().enumerate() {
            let op = step.get("op").and_then(Value::as_str).unwrap_or("?");
            let [f_sel, f_up, f_down, f_del] = self.step_focus[index].clone();
            let (s, u, d, r) = (
                entity.clone(),
                entity.clone(),
                entity.clone(),
                entity.clone(),
            );
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(format!("wf-sel-{index}"), f_sel)
                            .label(format!("{}. {op}", index + 1))
                            .variant(if self.selected == Some(index) {
                                Variant::Primary
                            } else {
                                Variant::Ghost
                            })
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| s.update(cx, |me, cx| me.select(index, cx))),
                    )
                    .child(
                        Button::new(format!("wf-up-{index}"), f_up)
                            .label("↑")
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(index == 0)
                            .on_click(move |_, _, cx| {
                                u.update(cx, |me, cx| me.move_by(index, -1, cx))
                            }),
                    )
                    .child(
                        Button::new(format!("wf-down-{index}"), f_down)
                            .label("↓")
                            .size(Size::Sm)
                            .dark(dark)
                            .disabled(index + 1 == steps.len())
                            .on_click(move |_, _, cx| {
                                d.update(cx, |me, cx| me.move_by(index, 1, cx))
                            }),
                    )
                    .child(
                        Button::new(format!("wf-del-{index}"), f_del)
                            .label("✕")
                            .variant(Variant::Danger)
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| r.update(cx, |me, cx| me.remove(index, cx))),
                    ),
            );
        }

        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(toolbar)
            .child(picker)
            .child(TextField::new("wf-name", t("workflow.name"), self.name.clone()).dark(dark))
            .child(list);
        if self.selected.is_some() {
            main = main.child(
                TextField::new("wf-params", t("workflow.params"), self.params.clone()).dark(dark),
            );
        }
        let on_add = entity.clone();
        main = main.child(
            div()
                .flex()
                .items_end()
                .gap(px(8.))
                .child(
                    div().flex_1().child(
                        TextField::new("wf-op", t("workflow.operation"), self.add_op.clone())
                            .dark(dark),
                    ),
                )
                .child(
                    Button::new("wf-add", self.add_focus.clone())
                        .label(t("workflow.addStep"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| on_add.update(cx, |me, cx| me.add(cx))),
                ),
        );
        let mut modes = div().flex().gap(px(6.));
        for (index, (value, key)) in MODES.iter().enumerate() {
            let on = entity.clone();
            let value = *value;
            modes = modes.child(
                Button::new(format!("wf-mode-{value}"), self.mode_focus[index].clone())
                    .label(t(key))
                    .variant(if mode == value {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .size(Size::Sm)
                    .dark(dark)
                    .on_click(move |_, _, cx| on.update(cx, |me, cx| me.set_mode(value, cx))),
            );
        }
        main = main
            .child(div().text_size(px(small)).child(t("workflow.output")))
            .child(modes)
            .child(
                TextField::new("wf-suffix", t("workflow.suffix"), self.suffix.clone()).dark(dark),
            );
        if mode == "overwrite" {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(t("workflow.overwriteWarning")),
            );
        }
        while self.file_del_focus.len() < self.files.len() {
            self.file_del_focus.push(cx.focus_handle());
        }
        let on_files = entity.clone();
        let mut files = div().flex().flex_col().gap(px(4.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().text_size(px(small)).child(t("workflow.files")))
                .child(
                    Button::new("wf-files", self.files_focus.clone())
                        .label(t("workflow.chooseFiles"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            on_files.update(cx, |me, cx| me.choose_files(cx))
                        }),
                ),
        );
        for (index, path) in self.files.iter().enumerate() {
            let on = entity.clone();
            let row = self.report.as_ref().and_then(|r| r.rows.get(index));
            let (mark, bad) = match row.map(|r| r.status.as_str()) {
                Some("done") => (format!(" — {}", t("workflow.resultDone")), false),
                Some("skipped") => (format!(" — {}", t("workflow.resultSkipped")), false),
                Some(_) => (
                    format!(
                        " — {}: {}",
                        t("workflow.resultFailed"),
                        row.and_then(|r| r.message.clone()).unwrap_or_default()
                    ),
                    true,
                ),
                None => (String::new(), false),
            };
            let name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let row_text = format!("{name}{mark}");
            register_text(format!("wf-file-{index}"), &row_text);
            files = files.child(
                div()
                    .id(format!("wf-file-{index}"))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(small))
                            .text_color(if bad {
                                rgba(colors.danger)
                            } else {
                                rgba(colors.muted)
                            })
                            .child(row_text),
                    )
                    .child(
                        Button::new(
                            format!("wf-file-del-{index}"),
                            self.file_del_focus[index].clone(),
                        )
                        .label("✕")
                        .variant(Variant::Danger)
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            on.update(cx, |me, cx| me.remove_file(index, cx))
                        }),
                    ),
            );
        }
        main = main.child(files);
        if let Some(r) = &self.report {
            let summary = t("workflow.doneCount")
                .replace("{{done}}", &r.done.to_string())
                .replace("{{failed}}", &r.failed.to_string())
                .replace("{{skipped}}", &r.skipped.to_string());
            register_text("wf-summary".into(), &summary);
            main = main.child(div().id("wf-summary").text_size(px(small)).child(summary));
        }
        if let Some((message, bad)) = self.status.clone() {
            register_text("wf-status".into(), &message);
            main = main.child(
                div()
                    .id("wf-status")
                    .text_size(px(small))
                    .text_color(if bad {
                        rgba(colors.danger)
                    } else {
                        rgba(colors.muted)
                    })
                    .child(message),
            );
        }

        let mut order = vec![
            self.new_focus.clone(),
            self.open_focus.clone(),
            self.save_focus.clone(),
            self.validate_focus.clone(),
            self.samples_focus.clone(),
        ];
        if self.show_samples {
            order.extend(self.sample_focus.iter().take(sample_count).cloned());
        }
        for f in &self.step_focus {
            order.extend(f.iter().cloned());
        }
        order.push(self.add_focus.clone());
        order.push(self.files_focus.clone());
        order.extend(self.file_del_focus.iter().take(self.files.len()).cloned());
        order.extend(self.mode_focus.iter().cloned());
        let dialog = TaskDialog::new("workflow-dialog", t("workflow.title"), dark)
            .icon("icons/scan-search.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("workflow.description"))
            .child(main)
            .run_label(t("workflow.run"))
            .can_run(!self.runner.running)
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Đăng ký dòng chữ vào cây gỡ lỗi để E2E đọc được nội dung.
fn register_text(id: String, text: &str) {
    chef_ui::a11y::register(chef_ui::a11y::Registered {
        id,
        role: "status",
        name: text.to_string(),
        disabled: false,
        focused: false,
        hovered: false,
        checked: None,
        value: Some(text.to_string()),
        bounds: None,
    });
}

/// Mở hộp thoại. `None`: kind chưa có hộp viết tay, viewer rơi về hộp thoại sinh từ schema.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Workflow {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| WorkflowEditor::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "title",
            "description",
            "new",
            "load",
            "save",
            "name",
            "steps",
            "addStep",
            "operation",
            "params",
            "output",
            "suffix",
            "noSteps",
            "validate",
            "run",
            "files",
            "chooseFiles",
            "noFiles",
            "doneCount",
            "resultDone",
            "resultFailed",
            "resultSkipped",
            "valid",
            "invalid",
            "jsonError",
            "loadFailed",
            "saveFailed",
            "overwriteWarning",
        ]
        .iter()
        .map(|k| format!("workflow.{k}"))
        .collect();
        keys.extend(MODES.iter().map(|(_, k)| k.to_string()));
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
