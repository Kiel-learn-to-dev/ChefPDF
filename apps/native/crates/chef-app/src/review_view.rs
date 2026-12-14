//! Màn hình kiểm tra và sửa bố cục (TASKS_RUST R5.53, R5.54; FEATURES N3), theo `LayoutReviewDialog.tsx`
//! của bản Electron: hai khung đều nhau (trang PDF gốc kèm viền khối đang chọn, và kết quả nhận diện),
//! bên dưới là danh sách khối để định vị, đổi loại và sửa chữ. Hai khung luôn cùng một trang (Trước/Sau).
//! Sửa xong, "Tiếp tục xuất" gửi các thay đổi cho `layout.review` rồi mở hộp thoại Xuất với `modelPath`
//! mới. Thêm so với Electron: ngăn xếp hoàn tác (D107). Logic thuần ở `layout_review.rs`.

use std::sync::Arc;
use std::sync::mpsc::channel;

use chef_pdf::render::Job;
use chef_ui::a11y;
use chef_ui::button::{Button, Size};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::{TaskDialog, TaskResult};
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, Div, EventEmitter, FocusHandle, IntoElement, Render, RenderImage,
    SharedString, Subscription, Window, div, img, prelude::*, px, relative, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::layout_review::{
    Change, Page, TEXT_KINDS, read_pages, region_style, reviewed_block, set_change, text_of,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::viewer::Viewer;

/// Chiều rộng ảnh trang hiện ra (px logic); mỗi khung rộng khoảng 409 px trong hộp thoại Xl.
const DISP_W: f32 = 380.0;
const MAX_LIST_H: f32 = 200.0;
/// Chiều cao tối đa của hai khung đối chiếu (60vh của `review.css` ở cửa sổ mặc định).
const MAX_COMPARISON_H: f32 = 340.0;

pub struct ReviewDialog {
    ctx: ProcessContext,
    return_to: FocusHandle,
    runner: Runner,
    model_path: Option<String>,
    /// Phiên riêng của hộp thoại khi tab chưa có phiên: mô hình bố cục nằm trong thư mục của phiên, nên
    /// phân tích và `layout.review` phải chạy trong cùng một phiên (phiên tạm mỗi job sẽ bị đóng).
    own_session: Option<String>,
    pages: Vec<Page>,
    warnings: Vec<String>,
    page: usize,
    selected: Option<usize>,
    changes: Vec<Change>,
    /// Ảnh chụp danh sách thay đổi trước mỗi lần sửa, để hoàn tác.
    history: Vec<Vec<Change>>,
    /// Khối đang gõ chữ: các lần gõ liên tiếp vào cùng khối chỉ ghi một mục hoàn tác.
    typing: Option<(usize, usize)>,
    image: Option<Arc<RenderImage>>,
    image_seq: u64,
    texts: Vec<gpui::Entity<TextInput>>,
    text_subs: Vec<Subscription>,
    locate_focus: Vec<FocusHandle>,
    analyze_focus: FocusHandle,
    prev_focus: FocusHandle,
    next_focus: FocusHandle,
    undo_focus: FocusHandle,
}

impl EventEmitter<ProcessEvent> for ReviewDialog {}

impl Drop for ReviewDialog {
    fn drop(&mut self) {
        if let (Some(id), Some(supervisor)) = (self.own_session.take(), self.ctx.supervisor.clone())
        {
            crate::process::close_session(&supervisor, &id);
        }
    }
}

impl ProcessView for ReviewDialog {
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

/// Điều khiển không có tương tác nhưng E2E cần đọc vị trí: đăng ký vào danh sách điều khiển và đo
/// bounds của phần tử con đầu tiên sau layout.
fn tracked(id: &str, role: &'static str, name: String, value: Option<String>) -> Div {
    a11y::register(a11y::Registered {
        id: id.to_string(),
        role,
        name,
        disabled: false,
        focused: false,
        hovered: false,
        checked: None,
        value,
        bounds: None,
    });
    let key = id.to_string();
    div()
        .flex()
        .flex_col()
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(b) = bounds.first() {
                a11y::set_bounds(&key, *b);
            }
        })
}

/// Chép mô hình ra thư mục tạm: file nằm trong thư mục của phiên và mất khi phiên đóng (hộp thoại này đóng
/// ngay khi mở hộp thoại Xuất), trong khi lõi đọc `modelPath` ở đường dẫn bất kỳ.
fn stash_model(path: &str) -> Result<String, String> {
    let source = std::path::Path::new(path);
    let name = source
        .file_name()
        .ok_or_else(|| "model path has no file name".to_string())?;
    let dir = stash_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join(name);
    std::fs::copy(source, &target).map_err(|e| e.to_string())?;
    Ok(target.display().to_string())
}

/// Thư mục tạm chứa mô hình đã chép (`stash_model`).
fn stash_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("chef-pdf-review")
}

/// Xóa bản chép mô hình, chỉ khi nó nằm trong thư mục chép tạm (không bao giờ xóa file ngoài đó).
pub(crate) fn remove_stashed_model(path: &str) {
    let path = std::path::Path::new(path);
    if path.parent() == Some(stash_dir().as_path()) {
        let _ = std::fs::remove_file(path);
    }
}

fn change_json(c: &Change) -> Value {
    let mut v = json!({"pageIndex": c.page_index, "blockIndex": c.block_index, "kind": c.kind});
    if let Some(level) = c.level {
        v["level"] = json!(level);
    }
    if let Some(text) = &c.text {
        v["text"] = json!(text);
    }
    v
}

impl ReviewDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            return_to,
            runner: Runner::default(),
            model_path: None,
            own_session: None,
            pages: Vec::new(),
            warnings: Vec::new(),
            page: 0,
            selected: None,
            changes: Vec::new(),
            history: Vec::new(),
            typing: None,
            image: None,
            image_seq: 0,
            texts: Vec::new(),
            text_subs: Vec::new(),
            locate_focus: Vec::new(),
            analyze_focus: cx.focus_handle(),
            prev_focus: cx.focus_handle(),
            next_focus: cx.focus_handle(),
            undo_focus: cx.focus_handle(),
        }
    }

    /// Ngữ cảnh chạy job: phiên của tab, hoặc phiên riêng đã mở.
    fn job_ctx(&self) -> ProcessContext {
        let mut ctx = self.ctx.clone();
        if ctx.session_id.is_none() {
            ctx.session_id = self.own_session.clone();
        }
        ctx
    }

    /// Mở phiên riêng từ file gốc (ở luồng nền) rồi chạy tiếp `then`.
    fn open_own_session(
        &mut self,
        cx: &mut Context<Self>,
        then: fn(&mut Self, &mut Context<Self>),
    ) {
        let (Some(supervisor), Some(path), Some(guard)) = (
            self.ctx.supervisor.clone(),
            self.ctx.source.clone(),
            self.ctx.guard.clone(),
        ) else {
            self.runner.result = Some(
                TaskResult::error(t("layoutReview.title")).detail(t("editor.coreUnavailable")),
            );
            cx.notify();
            return;
        };
        let password = self.ctx.password.clone();
        self.runner.running = true;
        let task = cx.background_executor().spawn(async move {
            let sup = supervisor
                .lock()
                .map_err(|_| crate::process::JobFail::Failed(t("editor.coreUnavailable")))?;
            crate::session::open(&sup, &path, &guard, password.as_ref())
                .map(|opened| opened.session_id)
                .map_err(crate::process::open_error_text)
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |me, cx| {
                me.runner.running = false;
                match outcome {
                    Ok(id) => {
                        me.own_session = Some(id);
                        then(me, cx);
                    }
                    Err(JobFail::Failed(message)) => {
                        me.runner.result =
                            Some(TaskResult::error(t("layoutReview.title")).detail(message));
                    }
                    Err(JobFail::Cancelled) => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn current(&self) -> Option<&Page> {
        self.pages.get(self.page)
    }

    fn analyze(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        self.runner.result = None;
        if self.ctx.session_id.is_none() && self.own_session.is_none() {
            self.open_own_session(cx, Self::analyze);
            return;
        }
        let ctx = self.job_ctx();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "layout.analyze",
            json!({"includeModel": true}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let pages = ok.data.get("model").map(read_pages).unwrap_or_default();
                        let path = ok.data.get("modelPath").and_then(Value::as_str);
                        match (pages.is_empty(), path) {
                            (false, Some(path)) => {
                                me.model_path = Some(path.to_string());
                                me.pages = pages;
                                me.warnings = ok.warnings;
                                me.page = 0;
                                me.selected = None;
                                me.changes.clear();
                                me.history.clear();
                                me.typing = None;
                                me.rebuild_texts(cx);
                                me.request_image(cx);
                            }
                            _ => {
                                me.runner.result = Some(
                                    TaskResult::error(t("layoutReview.title"))
                                        .detail(t("layoutReview.badResult")),
                                );
                            }
                        }
                    }
                    Err(JobFail::Cancelled) => {
                        me.runner.result = Some(TaskResult::cancelled(t("jobs.status.cancelled")));
                    }
                    Err(JobFail::Failed(message)) => {
                        me.runner.result =
                            Some(TaskResult::error(t("layoutReview.title")).detail(message));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Dựng lại ô chữ của các khối trang hiện tại từ danh sách thay đổi (không phát sự kiện sửa).
    fn rebuild_texts(&mut self, cx: &mut Context<Self>) {
        self.texts.clear();
        self.text_subs.clear();
        self.locate_focus.clear();
        let Some(page) = self.pages.get(self.page).cloned() else {
            return;
        };
        for (index, block) in page.blocks.iter().enumerate() {
            let reviewed = reviewed_block(block, &self.changes, page.index, index);
            let entity = cx.new(|cx| {
                let mut input = TextInput::new(cx, "");
                input.set_text(&reviewed.text, cx);
                input
            });
            self.text_subs.push(cx.subscribe(
                &entity,
                move |me, input, event: &TextInputEvent, cx| {
                    if matches!(event, TextInputEvent::Changed) {
                        let text = input.read(cx).text().to_string();
                        me.edit_text(index, text, cx);
                    }
                },
            ));
            self.texts.push(entity);
            self.locate_focus.push(cx.focus_handle());
        }
    }

    /// Ghi một thay đổi vào danh sách; `typing` là khóa gộp các lần gõ chữ liên tiếp.
    fn record(&mut self, change: Change, typing: Option<(usize, usize)>) {
        if typing.is_none() || self.typing != typing {
            self.history.push(self.changes.clone());
        }
        self.typing = typing;
        self.changes = set_change(&self.changes, change);
    }

    fn edit_text(&mut self, block: usize, text: String, cx: &mut Context<Self>) {
        let Some(page) = self.current().cloned() else {
            return;
        };
        let Some(source) = page.blocks.get(block) else {
            return;
        };
        let reviewed = reviewed_block(source, &self.changes, page.index, block);
        if reviewed.text == text {
            return;
        }
        let change = Change {
            page_index: page.index,
            block_index: block,
            kind: reviewed.kind.clone(),
            level: (reviewed.kind == "heading").then_some(reviewed.level),
            text: Some(text),
        };
        self.record(change, Some((page.index, block)));
        cx.notify();
    }

    fn choose_kind(&mut self, block: usize, kind_index: usize, cx: &mut Context<Self>) {
        let Some(page) = self.current().cloned() else {
            return;
        };
        let (Some(source), Some(kind)) = (page.blocks.get(block), TEXT_KINDS.get(kind_index))
        else {
            return;
        };
        let reviewed = reviewed_block(source, &self.changes, page.index, block);
        if reviewed.kind == *kind {
            return;
        }
        let existing_text = self
            .changes
            .iter()
            .find(|c| c.page_index == page.index && c.block_index == block)
            .and_then(|c| c.text.clone());
        let change = Change {
            page_index: page.index,
            block_index: block,
            kind: (*kind).to_string(),
            level: (*kind == "heading").then_some(reviewed.level),
            text: existing_text,
        };
        self.record(change, None);
        cx.notify();
    }

    fn choose_level(&mut self, block: usize, level_index: usize, cx: &mut Context<Self>) {
        let Some(page) = self.current().cloned() else {
            return;
        };
        let Some(source) = page.blocks.get(block) else {
            return;
        };
        let reviewed = reviewed_block(source, &self.changes, page.index, block);
        let level = level_index as i64 + 1;
        if reviewed.level == level {
            return;
        }
        let existing_text = self
            .changes
            .iter()
            .find(|c| c.page_index == page.index && c.block_index == block)
            .and_then(|c| c.text.clone());
        let change = Change {
            page_index: page.index,
            block_index: block,
            kind: "heading".to_string(),
            level: Some(level),
            text: existing_text,
        };
        self.record(change, None);
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.history.pop() {
            self.changes = previous;
            self.typing = None;
            self.rebuild_texts(cx);
            cx.notify();
        }
    }

    fn goto(&mut self, page: usize, cx: &mut Context<Self>) {
        if page >= self.pages.len() || page == self.page {
            return;
        }
        self.page = page;
        self.selected = None;
        self.typing = None;
        self.rebuild_texts(cx);
        self.request_image(cx);
        cx.notify();
    }

    /// Dựng ảnh trang hiện tại ở luồng render (không chặn giao diện).
    fn request_image(&mut self, cx: &mut Context<Self>) {
        self.image = None;
        self.image_seq += 1;
        let seq = self.image_seq;
        let Some((handle, doc)) = self.ctx.render.clone() else {
            return;
        };
        let Some(page) = self.pages.get(self.page) else {
            return;
        };
        if page.width <= 0.0 || page.height <= 0.0 {
            return;
        }
        let width = (DISP_W * 2.0) as u32;
        let height = (f64::from(width) * page.height / page.width)
            .round()
            .max(1.0) as u32;
        let (tx, rx) = channel();
        let sent = handle.send(Job::Render {
            id: handle.next_id(),
            doc,
            index: page.index,
            width,
            height,
            reply: tx,
        });
        if sent.is_err() {
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { rx.recv().ok() });
        cx.spawn(async move |this, cx| {
            let reply = task.await;
            let _ = this.update(cx, |me, cx| {
                if me.image_seq != seq {
                    return;
                }
                let Some(Ok(page_image)) = reply.map(|r| r.result) else {
                    return;
                };
                let mut bgra = page_image.bgra;
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                if let Some(buffer) =
                    image::RgbaImage::from_raw(page_image.width, page_image.height, bgra)
                {
                    me.image = Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Mô hình đã chốt: chép ra thư mục tạm rồi mở hộp thoại Xuất với bản chép.
    fn finish_with(&mut self, model_path: &str, cx: &mut Context<Self>) {
        match stash_model(model_path) {
            Ok(path) => cx.emit(ProcessEvent::OpenExport(path)),
            Err(message) => {
                self.runner.result =
                    Some(TaskResult::error(t("layoutReview.save")).detail(message));
                cx.notify();
            }
        }
    }

    fn can_run(&self) -> bool {
        !self.runner.running && self.model_path.is_some()
    }

    /// "Tiếp tục xuất": có thay đổi thì lưu thành mô hình mới rồi mở hộp thoại Xuất với mô hình đó.
    fn run(&mut self, cx: &mut Context<Self>) {
        let Some(model_path) = self.model_path.clone() else {
            return;
        };
        if self.runner.running {
            return;
        }
        if self.changes.is_empty() {
            self.finish_with(&model_path, cx);
            return;
        }
        let changes: Vec<Value> = self.changes.iter().map(change_json).collect();
        self.runner.result = None;
        let ctx = self.job_ctx();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "layout.review",
            json!({"modelPath": model_path, "changes": changes}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => match ok.data.get("modelPath").and_then(Value::as_str) {
                        Some(path) => me.finish_with(path, cx),
                        None => {
                            me.runner.result = Some(
                                TaskResult::error(t("layoutReview.title"))
                                    .detail(t("layoutReview.badResult")),
                            );
                        }
                    },
                    Err(JobFail::Cancelled) => {
                        me.runner.result = Some(TaskResult::cancelled(t("jobs.status.cancelled")));
                    }
                    Err(JobFail::Failed(message)) => {
                        me.runner.result =
                            Some(TaskResult::error(t("layoutReview.save")).detail(message));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for ReviewDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let running = self.runner.running;

        let mut tab_order = vec![self.analyze_focus.clone()];
        let on_analyze = entity.clone();
        let mut main = div().flex().flex_col().w_full().gap(px(12.));
        let mut head = div().flex().items_center().gap(px(8.)).child(
            Button::new("review-analyze", self.analyze_focus.clone())
                .label(t("layoutReview.analyze"))
                .size(Size::Sm)
                .dark(dark)
                .disabled(running)
                .on_click(move |_, _, cx| on_analyze.update(cx, |me, cx| me.analyze(cx))),
        );
        if !self.pages.is_empty() {
            let (on_prev, on_next, on_undo) = (entity.clone(), entity.clone(), entity.clone());
            let (page, last) = (self.page, self.pages.len() - 1);
            tab_order.extend([
                self.prev_focus.clone(),
                self.next_focus.clone(),
                self.undo_focus.clone(),
            ]);
            head = head
                .child(
                    Button::new("review-prev", self.prev_focus.clone())
                        .label(t("layoutReview.previous"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(running || page == 0)
                        .on_click(move |_, _, cx| {
                            on_prev.update(cx, |me, cx| me.goto(me.page.saturating_sub(1), cx));
                        }),
                )
                .child(tracked_page_label(
                    t_with(
                        "layoutReview.page",
                        &[
                            ("page", &(page + 1).to_string()),
                            ("count", &self.pages.len().to_string()),
                        ],
                    ),
                    small,
                ))
                .child(
                    Button::new("review-next", self.next_focus.clone())
                        .label(t("layoutReview.next"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(running || page >= last)
                        .on_click(move |_, _, cx| {
                            on_next.update(cx, |me, cx| me.goto(me.page + 1, cx));
                        }),
                )
                .child(
                    Button::new("review-undo", self.undo_focus.clone())
                        .label(t("layoutReview.undo"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(running || self.history.is_empty())
                        .on_click(move |_, _, cx| on_undo.update(cx, |me, cx| me.undo(cx))),
                );
        }
        main = main.child(head);
        if !self.warnings.is_empty() {
            main = main.child(div().text_size(px(small)).child(t_with(
                "layoutReview.warnings",
                &[("warnings", &self.warnings.join(", "))],
            )));
        }

        let Some(page) = self.pages.get(self.page).cloned() else {
            main = main.child(div().text_size(px(small)).child(t("layoutReview.hint")));
            return self.finish(main, tab_order, window, cx);
        };

        // Hai khung đều nhau: trang gốc (kèm viền khối đang chọn) và kết quả nhận diện.
        let display_h = if page.width > 0.0 {
            (f64::from(DISP_W) * page.height / page.width) as f32
        } else {
            DISP_W * 1.4
        };
        let mut frame = div()
            .relative()
            .flex_none()
            .w(px(DISP_W))
            .h(px(display_h))
            .border_1()
            .border_color(rgba(colors.border));
        if let Some(image) = self.image.clone() {
            frame = frame.child(img(image).w(px(DISP_W)).h(px(display_h)));
        }
        if let Some(block) = self.selected.and_then(|i| page.blocks.get(i))
            && let Some((left, top, width, height)) = region_style(&page, block)
        {
            frame = frame.child(
                tracked(
                    "review-outline",
                    "region",
                    t("layoutReview.locate"),
                    Some(format!("{left:.2},{top:.2},{width:.2},{height:.2}")),
                )
                .absolute()
                .left(relative((left / 100.0) as f32))
                .top(relative((top / 100.0) as f32))
                .w(relative((width / 100.0) as f32))
                .h(relative((height / 100.0) as f32))
                .child(
                    div()
                        .size_full()
                        .border_2()
                        .border_color(rgba(colors.danger)),
                ),
            );
        }
        let left_pane = tracked(
            "review-pane-original",
            "region",
            t("layoutReview.original"),
            None,
        )
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(small)).child(t("layoutReview.original")))
                .child(
                    tracked("review-page-image", "img", t("layoutReview.original"), None)
                        .child(frame),
                ),
        );

        let lines: Vec<String> = page
            .blocks
            .iter()
            .enumerate()
            .map(|(i, block)| {
                let r = reviewed_block(block, &self.changes, page.index, i);
                let kind = t(&format!("layoutReview.kinds.{}", r.kind));
                let kind = if r.kind == "heading" {
                    format!("{kind} {}", r.level)
                } else {
                    kind
                };
                format!("{kind}: {}", r.text)
            })
            .collect();
        let mut result = div().flex().flex_col().gap(px(4.)).text_size(px(small));
        if lines.is_empty() {
            result = result.child(t("layoutReview.emptyPage"));
        }
        for (i, line) in lines.iter().enumerate() {
            let selected = self.selected == Some(i);
            result = result.child(
                div()
                    .px(px(6.))
                    .py(px(3.))
                    .border_1()
                    .border_color(rgba(if selected {
                        colors.danger
                    } else {
                        colors.border
                    }))
                    .child(line.clone()),
            );
        }
        let right_pane = tracked(
            "review-pane-result",
            "region",
            t("layoutReview.result"),
            Some(lines.join(" | ")),
        )
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(small)).child(t("layoutReview.result")))
                .child(result),
        );
        // Như `.layout-review__comparison` (max-height 60vh): hai khung cuộn chung khi trang cao.
        main = main.child(
            tracked("review-comparison", "region", t("layoutReview.title"), None).child(
                div()
                    .id("review-comparison-scroll")
                    .w_full()
                    .max_h(px(MAX_COMPARISON_H))
                    .overflow_y_scroll()
                    .child(div().flex().gap(px(12.)).child(left_pane).child(right_pane)),
            ),
        );

        // Danh sách khối: định vị, đổi loại, sửa chữ.
        let mut list = div()
            .id("review-blocks-scroll")
            .flex()
            .flex_col()
            .gap(px(8.))
            .max_h(px(MAX_LIST_H))
            .overflow_y_scroll();
        for (i, block) in page.blocks.iter().enumerate() {
            let reviewed = reviewed_block(block, &self.changes, page.index, i);
            let editable = !block.runs.is_empty() && TEXT_KINDS.contains(&block.kind.as_str());
            let index_text = (i + 1).to_string();
            let on_locate = entity.clone();
            let locate_focus = self.locate_focus.get(i).cloned();
            let mut row = div().flex().items_center().gap(px(8.));
            if let Some(focus) = locate_focus {
                tab_order.push(focus.clone());
                row = row.child(
                    Button::new(SharedString::from(format!("review-locate-{i}")), focus)
                        .label(t_with("layoutReview.locate", &[("index", &index_text)]))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            on_locate.update(cx, |me, cx| {
                                me.selected = Some(i);
                                cx.notify();
                            });
                        }),
                );
            }
            if editable {
                let id = SharedString::from(format!("review-kind-{i}"));
                tab_order.push(select::trigger_focus(id.clone(), window, cx));
                let on_kind = entity.clone();
                let selected_kind = TEXT_KINDS
                    .iter()
                    .position(|k| *k == reviewed.kind)
                    .unwrap_or(TEXT_KINDS.len() - 1);
                row = row.child(
                    Select::new(
                        id,
                        t_with("layoutReview.kindFor", &[("index", &index_text)]),
                        TEXT_KINDS
                            .iter()
                            .map(|k| SharedString::from(t(&format!("layoutReview.kinds.{k}"))))
                            .collect(),
                    )
                    .selected(selected_kind)
                    .width(180.0)
                    .dark(dark)
                    .on_change(move |index, _, cx| {
                        on_kind.update(cx, |me, cx| me.choose_kind(i, index, cx));
                    }),
                );
                if reviewed.kind == "heading" {
                    let id = SharedString::from(format!("review-level-{i}"));
                    tab_order.push(select::trigger_focus(id.clone(), window, cx));
                    let on_level = entity.clone();
                    row = row.child(
                        Select::new(
                            id,
                            t_with("layoutReview.headingLevel", &[("index", &index_text)]),
                            (1..=6).map(|n| SharedString::from(n.to_string())).collect(),
                        )
                        .selected((reviewed.level.clamp(1, 6) - 1) as usize)
                        .width(80.0)
                        .dark(dark)
                        .on_change(move |index, _, cx| {
                            on_level.update(cx, |me, cx| me.choose_level(i, index, cx));
                        }),
                    );
                }
            } else {
                row = row.child(
                    div()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(t_with_default(
                            &format!("layoutReview.kinds.{}", block.kind),
                            &block.kind,
                        )),
                );
            }
            let mut item = div().flex().flex_col().gap(px(6.)).child(row);
            if editable {
                if let Some(input) = self.texts.get(i) {
                    item = item.child(
                        TextField::new(
                            SharedString::from(format!("review-text-{i}")),
                            t_with("layoutReview.textFor", &[("index", &index_text)]),
                            input.clone(),
                        )
                        .dark(dark),
                    );
                }
            } else {
                let text = text_of(block);
                item = item.child(div().text_size(px(small)).child(if text.is_empty() {
                    t("layoutReview.nonText")
                } else {
                    text
                }));
            }
            list = list.child(
                div()
                    .p(px(8.))
                    .border_1()
                    .border_color(rgba(colors.border))
                    .child(item),
            );
        }
        main = main
            .child(div().text_size(px(small)).child(t("layoutReview.blocks")))
            .child(tracked("review-blocks", "list", t("layoutReview.blocks"), None).child(list));
        self.finish(main, tab_order, window, cx)
    }
}

/// Nhãn của khóa i18n, hoặc chính `fallback` khi chưa có bản dịch (loại khối lạ).
fn t_with_default(key: &str, fallback: &str) -> String {
    let text = t(key);
    if text == key {
        fallback.to_string()
    } else {
        text
    }
}

fn tracked_page_label(text: String, size: f32) -> impl IntoElement {
    tracked(
        "review-page-label",
        "status",
        text.clone(),
        Some(text.clone()),
    )
    .child(div().text_size(px(size)).child(text))
}

impl ReviewDialog {
    fn finish(
        &mut self,
        main: Div,
        tab_order: Vec<FocusHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dialog = TaskDialog::new("review-dialog", t("layoutReview.title"), self.ctx.dark)
            .icon("icons/scan-text.svg")
            .size(Width::Xl)
            .return_focus(self.return_to.clone())
            .description(t("layoutReview.description"))
            .child(main)
            .run_label(t("layoutReview.export"))
            .can_run(self.can_run())
            .tab_order(tab_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở màn hình kiểm tra bố cục. Chỉ `Custom::LayoutReview` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::LayoutReview {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| ReviewDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stashed_models_are_removed_but_other_files_never() {
        let source = std::env::temp_dir().join(format!("chef-review-src-{}", std::process::id()));
        std::fs::create_dir_all(&source).unwrap();
        let model = source.join("model-abc.json");
        std::fs::write(&model, "{}").unwrap();
        let stashed = stash_model(&model.display().to_string()).unwrap();
        assert!(std::path::Path::new(&stashed).is_file());
        remove_stashed_model(&stashed);
        assert!(!std::path::Path::new(&stashed).exists());
        // Ngoài thư mục chép tạm: giữ nguyên.
        remove_stashed_model(&model.display().to_string());
        assert!(model.is_file());
        let _ = std::fs::remove_dir_all(&source);
    }
}
