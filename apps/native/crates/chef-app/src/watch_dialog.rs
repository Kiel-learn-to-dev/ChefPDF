//! Thư mục tự động viết tay (TASKS_RUST R5.63; FEATURES O3, D42): chọn thư mục nguồn và đầu ra, nạp
//! quy trình JSON, bắt đầu và dừng theo dõi. Bộ lặp là `watch::Watcher`; ở đây nối nó với lõi thật
//! (`watch.scan`, `workflow.run`, `watch.markDone`, `watch.release`) trên một luồng nền. Trạng thái nằm
//! trong biến toàn cục nên đóng hộp thoại không dừng theo dõi; dừng bằng nút "Dừng sau đợt hiện tại".

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use chef_rpc::Supervisor;
use chef_ui::button::{Button, Size};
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
    Colors, JobSlot, ProcessContext, ProcessEvent, ProcessView, Runner, Target, run_blocking,
    text_entity, wire,
};
use crate::viewer::Viewer;
use crate::watch::{ReadyFile, ScanData, WatchApi, WatchRun, WatchSnapshot, WatchStatus, Watcher};
use crate::workflow_model::{
    WatchConfig, parse_workflow_json, valid_watch_config, watch_delay_ms, watch_ledger_path,
};

/// Trạng thái dùng chung giữa luồng theo dõi và giao diện.
struct Shared {
    snapshot: WatchSnapshot,
    stop: Arc<AtomicBool>,
    active: bool,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| {
    Mutex::new(Shared {
        snapshot: WatchSnapshot::default(),
        stop: Arc::new(AtomicBool::new(false)),
        active: false,
    })
});

fn snapshot() -> (WatchSnapshot, bool) {
    SHARED
        .lock()
        .map(|s| (s.snapshot.clone(), s.active))
        .unwrap_or_default()
}

fn set_current(file: Option<String>) {
    if let Ok(mut s) = SHARED.lock() {
        s.snapshot.current_file = file;
    }
}

/// Nối `WatchApi` với lõi qua `run_blocking`.
struct CoreApi {
    supervisor: Arc<Mutex<Supervisor>>,
    slot: JobSlot,
}

impl CoreApi {
    fn call(&self, op: &str, params: &Value) -> Result<Value, String> {
        run_blocking(&self.supervisor, &Target::None, op, params, &self.slot)
            .map(|ok| ok.data)
            .map_err(|e| match e {
                crate::process::JobFail::Cancelled => t("watch.runFailed"),
                crate::process::JobFail::Failed(m) => m,
            })
    }
}

/// Đọc `watch.scan` thành danh sách file sẵn sàng.
pub fn read_scan(d: &Value) -> ScanData {
    let ready = d
        .get("ready")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    Some(ReadyFile {
                        path: f.get("path")?.as_str()?.to_string(),
                        size: f.get("size").and_then(Value::as_u64).unwrap_or(0),
                        mtime_ns: f.get("mtimeNs").and_then(Value::as_i64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    ScanData {
        ready,
        pending: d.get("pending").and_then(Value::as_u64).unwrap_or(0),
    }
}

impl WatchApi for CoreApi {
    fn scan(&mut self, params: &Value) -> Result<ScanData, String> {
        self.call("watch.scan", params).map(|d| read_scan(&d))
    }

    fn run(&mut self, request: &Value) -> Result<Value, String> {
        let first = request
            .pointer("/files/0/path")
            .and_then(Value::as_str)
            .map(String::from);
        set_current(first);
        let result = self.call("workflow.run", request);
        set_current(None);
        result
    }

    fn mark_done(&mut self, params: &Value) -> Result<(), String> {
        self.call("watch.markDone", params).map(|_| ())
    }

    fn release(&mut self, params: &Value) -> Result<(), String> {
        self.call("watch.release", params).map(|_| ())
    }
}

/// Chạy vòng theo dõi trên luồng nền tới khi cờ dừng bật. Mỗi lượt quét xong thì đẩy ảnh chụp trạng thái.
fn spawn_watch(supervisor: Arc<Mutex<Supervisor>>, config: WatchConfig, ledger: String) {
    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut s) = SHARED.lock() {
        s.stop = stop.clone();
        s.active = true;
        s.snapshot = WatchSnapshot {
            status: WatchStatus::Running,
            ..WatchSnapshot::default()
        };
    }
    std::thread::spawn(move || {
        let mut api = CoreApi {
            supervisor,
            slot: JobSlot::default(),
        };
        let mut watcher = Watcher::new();
        watcher.snapshot.status = WatchStatus::Running;
        let variables = json!({});
        let secrets = json!({});
        let run = WatchRun {
            config: &config,
            variables: &variables,
            secrets: &secrets,
            ledger_path: &ledger,
        };
        let stopped = || stop.load(Ordering::SeqCst);
        let now = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
        };
        let mut failure: Option<String> = None;
        while !stopped() {
            if let Err(e) = watcher.cycle(&mut api, &run, &stopped, &now) {
                failure = Some(e);
                break;
            }
            if let Ok(mut s) = SHARED.lock() {
                let status = s.snapshot.status;
                s.snapshot = watcher.snapshot.clone();
                s.snapshot.status = if stopped() {
                    WatchStatus::Stopping
                } else {
                    status
                };
            }
            // Ngủ theo từng nhịp ngắn để dừng có hiệu lực nhanh.
            let mut left = watch_delay_ms(config.poll_seconds);
            while left > 0 && !stopped() {
                let step = left.min(100);
                std::thread::sleep(Duration::from_millis(step));
                left -= step;
            }
        }
        watcher.snapshot.current_file = None;
        watcher.snapshot.queued = 0;
        match failure {
            Some(e) => {
                watcher.snapshot.status = WatchStatus::Error;
                watcher.snapshot.error = Some(e);
            }
            None => watcher.snapshot.status = WatchStatus::Stopped,
        }
        if let Ok(mut s) = SHARED.lock() {
            s.snapshot = watcher.snapshot;
            s.active = false;
        }
    });
}

pub struct WatchDialog {
    ctx: ProcessContext,
    source: Entity<TextInput>,
    output: Entity<TextInput>,
    pattern: Entity<TextInput>,
    poll: Entity<TextInput>,
    settle: Entity<TextInput>,
    workflow: Option<Value>,
    status: Option<String>,
    load_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for WatchDialog {}

impl ProcessView for WatchDialog {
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

/// Đọc số từ ô văn bản; `None` khi không phải số.
fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok()
}

impl WatchDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let source = text_entity(cx, &mut subs, "", t("watch.source"));
        let output = text_entity(cx, &mut subs, "", t("watch.output"));
        let pattern = text_entity(cx, &mut subs, "*.pdf", t("watch.pattern"));
        let poll = text_entity(cx, &mut subs, "5", t("watch.pollSeconds"));
        let settle = text_entity(cx, &mut subs, "3", t("watch.settleSeconds"));
        // Làm tươi trạng thái từ luồng nền.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            ctx,
            source,
            output,
            pattern,
            poll,
            settle,
            workflow: None,
            status: None,
            load_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn load_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(path) = crate::dialogs::open_json(self.ctx.initial_dir.as_deref()) else {
            return;
        };
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse_workflow_json(&text).ok())
        {
            Some(flow) => {
                self.workflow = Some(flow);
                self.status = None;
            }
            None => self.status = Some(t("watch.loadFailed")),
        }
        cx.notify();
    }

    fn config(&self, cx: &gpui::App) -> Result<WatchConfig, String> {
        let source = self.source.read(cx).text().trim().to_string();
        let output = self.output.read(cx).text().trim().to_string();
        if source.is_empty() {
            return Err(t("watch.noSource"));
        }
        if output.is_empty() {
            return Err(t("watch.noOutput"));
        }
        let Some(workflow) = self.workflow.clone() else {
            return Err(t("watch.noWorkflow"));
        };
        let config = WatchConfig {
            source_folder: source,
            output_folder: output,
            workflow,
            poll_seconds: number(self.poll.read(cx).text()).unwrap_or(f64::NAN),
            settle_seconds: number(self.settle.read(cx).text()).unwrap_or(f64::NAN),
            pattern: self.pattern.read(cx).text().trim().to_string(),
        };
        if valid_watch_config(&config) {
            Ok(config)
        } else {
            Err(t("watch.invalidWorkflow"))
        }
    }

    /// Nút chính: bắt đầu theo dõi, hoặc yêu cầu dừng sau đợt hiện tại khi đang theo dõi.
    fn toggle(&mut self, cx: &mut Context<Self>) {
        let (_, active) = snapshot();
        if active {
            if let Ok(s) = SHARED.lock() {
                s.stop.store(true, Ordering::SeqCst);
            }
            cx.notify();
            return;
        }
        let config = match self.config(cx) {
            Ok(c) => c,
            Err(message) => {
                self.status = Some(message);
                cx.notify();
                return;
            }
        };
        let Some(supervisor) = self.ctx.supervisor.clone() else {
            self.status = Some(t("editor.coreUnavailable"));
            cx.notify();
            return;
        };
        let id = config
            .workflow
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("workflow");
        let ledger = watch_ledger_path(&config.source_folder, id, cfg!(windows));
        self.status = None;
        spawn_watch(supervisor, config, ledger);
        cx.notify();
    }
}

fn status_text(s: WatchStatus) -> String {
    t(match s {
        WatchStatus::Stopped => "watch.stopped",
        WatchStatus::Running => "watch.running",
        WatchStatus::Stopping => "watch.stopping",
        WatchStatus::Error => "watch.error",
    })
}

impl Render for WatchDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let small = chef_theme::shared::TEXT_SM;
        let entity = cx.entity();
        let (snap, active) = snapshot();
        let flow_name = self
            .workflow
            .as_ref()
            .and_then(|w| w.get("name").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let load = entity.clone();
        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.))
            .child(
                TextField::new("watch-source", t("watch.source"), self.source.clone()).dark(dark),
            )
            .child(
                TextField::new("watch-output", t("watch.output"), self.output.clone()).dark(dark),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("watch-load", self.load_focus.clone())
                            .label(t("watch.loadWorkflow"))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                load.update(cx, |me, cx| me.load_workflow(cx))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(if flow_name.is_empty() {
                                t("watch.chooseWorkflow")
                            } else {
                                flow_name
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div().flex_1().child(
                            TextField::new(
                                "watch-pattern",
                                t("watch.pattern"),
                                self.pattern.clone(),
                            )
                            .dark(dark),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            TextField::new("watch-poll", t("watch.pollSeconds"), self.poll.clone())
                                .dark(dark),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            TextField::new(
                                "watch-settle",
                                t("watch.settleSeconds"),
                                self.settle.clone(),
                            )
                            .dark(dark),
                        ),
                    ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("watch.limits")),
            );
        main = main.child(div().id("watch-status").text_size(px(small)).child(format!(
            "{}: {} · {} · {}",
            t("watch.status"),
            status_text(snap.status),
            t("watch.pending").replace("{{count}}", &snap.pending.to_string()),
            t("watch.queued").replace("{{count}}", &snap.queued.to_string()),
        )));
        if let Some(file) = &snap.current_file {
            main = main.child(
                div()
                    .text_size(px(small))
                    .child(format!("{}: {file}", t("watch.current"))),
            );
        }
        if let Some(e) = &snap.error {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(e.clone()),
            );
        }
        main = main.child(div().text_size(px(small)).child(t("watch.recent")));
        if snap.recent.is_empty() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("watch.emptyResults")),
            );
        }
        for (index, r) in snap.recent.iter().enumerate() {
            let name = std::path::Path::new(&r.path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| r.path.clone());
            let label = t(match r.status.as_str() {
                "done" => "watch.done",
                "skipped" => "watch.skipped",
                _ => "watch.failed",
            });
            main = main.child(
                div()
                    .id(format!("watch-result-{index}"))
                    .text_size(px(small))
                    .child(format!("{label} · {name}")),
            );
        }
        if let Some(message) = self.status.clone() {
            main = main.child(
                div()
                    .id("watch-message")
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }
        let stopping = matches!(snap.status, WatchStatus::Stopping) && active;
        let dialog = TaskDialog::new("watch-dialog", t("watch.title"), dark)
            .icon("icons/scan-search.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("watch.description"))
            .child(main)
            .run_label(if active {
                t("watch.stop")
            } else {
                t("watch.start")
            })
            .can_run(!stopping)
            .tab_order(vec![self.load_focus.clone()]);
        wire(dialog, self, cx, Self::toggle)
    }
}

/// Mở hộp thoại. `None`: kind khác.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Watch {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| WatchDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_data_is_read_from_core_output() {
        let d = json!({"ready":[{"path":"a.pdf","size":3,"mtimeNs":9},{"nope":1}],"pending":2});
        let s = read_scan(&d);
        assert_eq!(s.ready.len(), 1);
        assert_eq!((s.ready[0].size, s.ready[0].mtime_ns, s.pending), (3, 9, 2));
        assert_eq!(read_scan(&Value::Null).ready.len(), 0);
    }

    #[test]
    fn numbers_reject_text() {
        assert_eq!(number(" 5 "), Some(5.0));
        assert_eq!(number("abc"), None);
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "title",
            "description",
            "source",
            "output",
            "pattern",
            "pollSeconds",
            "settleSeconds",
            "loadWorkflow",
            "chooseWorkflow",
            "limits",
            "status",
            "pending",
            "queued",
            "current",
            "recent",
            "emptyResults",
            "done",
            "failed",
            "skipped",
            "start",
            "stop",
            "stopped",
            "running",
            "stopping",
            "error",
            "noSource",
            "noOutput",
            "noWorkflow",
            "invalidWorkflow",
            "loadFailed",
            "runFailed",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for k in keys {
                assert!(
                    catalog.contains_key(&format!("watch.{k}")),
                    "{lang:?}: thiếu {k}"
                );
            }
        }
    }
}
