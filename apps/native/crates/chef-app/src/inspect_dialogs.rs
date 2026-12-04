//! Hộp thoại "Soi file & dọn dữ liệu ẩn" viết tay (TASKS_RUST R5.47, R5.46; FEATURES J3, J4): quét
//! bằng `inspect.hiddenData` khi mở, liệt kê phát hiện theo nhóm (mức độ, số lượng, gợi ý, danh sách
//! mục), tick nhóm gỡ được rồi gỡ bằng `inspect.removeHidden` qua `ApplyRevision` (có hoàn tác).
//! Chữ ẩn chỉ được báo cáo. Logic thuần ở `inspect_model.rs`.
//!
//! Chưa có: bảng tổng kết trước/sau sau khi gỡ (hộp thoại đóng khi áp revision; tổng kết là
//! `read_remove_summary`, chưa hiển thị).

use std::collections::BTreeSet;

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use gpui::{
    AnyView, Context, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Window, div,
    prelude::*, px, rgba,
};
use serde_json::json;

use crate::custom_dialogs::{self, Custom};
use crate::inspect_model::{
    Finding, Severity, item_text, present_findings, read_findings, removable_of, remove_params,
};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::viewer::Viewer;

/// Số mục tối đa hiện khi mở một nhóm (lõi có thể trả rất nhiều).
const MAX_ITEMS_SHOWN: usize = 50;

pub struct InspectDialog {
    ctx: ProcessContext,
    /// None: đang quét lần đầu.
    findings: Option<Vec<Finding>>,
    selected: BTreeSet<String>,
    expanded: BTreeSet<String>,
    error: Option<String>,
    need_scan: bool,
    rescan_focus: FocusHandle,
    /// Hai tiêu điểm (tick, mở danh sách) cho mỗi nhóm có mặt.
    row_focus: Vec<(FocusHandle, FocusHandle)>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for InspectDialog {}

impl ProcessView for InspectDialog {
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

fn severity_key(s: Severity) -> &'static str {
    match s {
        Severity::Info => "inspect.severity.info",
        Severity::Warn => "inspect.severity.warn",
        Severity::Risk => "inspect.severity.risk",
    }
}

impl InspectDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            ctx,
            findings: None,
            selected: BTreeSet::new(),
            expanded: BTreeSet::new(),
            error: None,
            need_scan: true,
            rescan_focus: cx.focus_handle(),
            row_focus: Vec::new(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        }
    }

    /// `inspect.hiddenData` trên phiên (hoặc phiên tạm từ file gốc); không đổi tài liệu.
    fn scan(&mut self, cx: &mut Context<Self>) {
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
            "inspect.hiddenData",
            json!({}),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let list = read_findings(&ok.data);
                        me.selected = removable_of(&list).into_iter().collect();
                        me.row_focus = present_findings(&list)
                            .iter()
                            .map(|_| (cx.focus_handle(), cx.focus_handle()))
                            .collect();
                        me.findings = Some(list);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
                        me.findings = Some(Vec::new());
                        me.error = Some(message);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn toggle_selected(&mut self, category: &str, on: bool, cx: &mut Context<Self>) {
        if on {
            self.selected.insert(category.to_string());
        } else {
            self.selected.remove(category);
        }
        cx.notify();
    }

    fn toggle_expanded(&mut self, category: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(category) {
            self.expanded.insert(category.to_string());
        }
        cx.notify();
    }

    fn selected_list(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    fn can_run(&self) -> bool {
        !self.runner.running && !self.selected.is_empty()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run() {
            return;
        }
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "inspect.removeHidden",
            params: remove_params(&self.selected_list()),
        });
    }
}

impl Render for InspectDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.need_scan {
            self.need_scan = false;
            self.scan(cx);
        }
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let mut main = div().flex().flex_col().w_full().gap(px(12.));
        match &self.findings {
            None => {
                main = main.child(div().text_size(px(small)).child(t("inspect.scanning")));
            }
            Some(list) => {
                let shown = present_findings(list);
                let removable = removable_of(list);
                if shown.is_empty() {
                    main = main.child(div().text_size(px(small)).child(t("inspect.clean")));
                }
                for (index, f) in shown.iter().enumerate() {
                    let (check_focus, open_focus) = self.row_focus[index].clone();
                    let category = f.category.clone();
                    let label = t(&format!("inspect.cat.{}", f.category));
                    let can_fix = f.fix_available && removable.contains(&f.category);
                    let head_left = if can_fix {
                        let on = entity.clone();
                        let cat = category.clone();
                        div().child(
                            Checkbox::new(
                                format!("inspect-cat-{index}"),
                                check_focus,
                                label,
                                if self.selected.contains(&category) {
                                    CheckState::Checked
                                } else {
                                    CheckState::Unchecked
                                },
                            )
                            .dark(dark)
                            .on_change(move |state, _, cx| {
                                let checked = *state == CheckState::Checked;
                                on.update(cx, |me, cx| me.toggle_selected(&cat, checked, cx));
                            }),
                        )
                    } else {
                        div().text_size(px(small)).child(label)
                    };
                    let tone = if f.severity == Severity::Info {
                        rgba(colors.muted)
                    } else {
                        rgba(colors.danger)
                    };
                    let hint_key = if f.fix_available {
                        format!("inspect.hint.{}", f.category)
                    } else {
                        format!("inspect.noFix.{}", f.category)
                    };
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(head_left)
                                .child(
                                    div()
                                        .text_size(px(small))
                                        .text_color(tone)
                                        .child(t(severity_key(f.severity))),
                                )
                                .child(div().text_size(px(small)).child(t_with(
                                    "inspect.count",
                                    &[("count", &f.count.to_string())],
                                ))),
                        )
                        .child(div().pl(px(28.)).text_size(px(small)).child(t(&hint_key)));
                    if !f.items.is_empty() {
                        let open = self.expanded.contains(&category);
                        let toggle = entity.clone();
                        let cat = category.clone();
                        row = row.child(
                            div().pl(px(28.)).flex().child(
                                Button::new(format!("inspect-items-{index}"), open_focus)
                                    .label(t_with(
                                        "inspect.showItems",
                                        &[("count", &f.items.len().to_string())],
                                    ))
                                    .variant(Variant::Ghost)
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        toggle.update(cx, |me, cx| me.toggle_expanded(&cat, cx));
                                    }),
                            ),
                        );
                        if open {
                            let tr = |key: &str, n: i64| {
                                let name = if key.ends_with(".page") {
                                    "page"
                                } else {
                                    "count"
                                };
                                t_with(key, &[(name, &n.to_string())])
                            };
                            row = row.child(
                                div().pl(px(40.)).flex().flex_col().gap(px(2.)).children(
                                    f.items.iter().take(MAX_ITEMS_SHOWN).map(|item| {
                                        div().text_size(px(small)).child(item_text(item, &tr))
                                    }),
                                ),
                            );
                        }
                    }
                    main = main.child(row);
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
        let on_rescan = entity;
        main = main
            .child(
                div().flex().child(
                    Button::new("inspect-rescan", self.rescan_focus.clone())
                        .label(t("inspect.rescan"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(self.runner.running)
                        .on_click(move |_, _, cx| {
                            on_rescan.update(cx, |me, cx| me.scan(cx));
                        }),
                ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .child(t("inspect.hiddenTextNote")),
            );

        let mut order = vec![self.rescan_focus.clone()];
        for (a, b) in &self.row_focus {
            order.push(a.clone());
            order.push(b.clone());
        }
        let dialog = TaskDialog::new("inspect-dialog", t("inspect.title"), dark)
            .icon("icons/scan-search.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("inspect.description"))
            .child(main)
            .run_label(t_with(
                "inspect.remove",
                &[("count", &self.selected.len().to_string())],
            ))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại soi file. Chỉ `Custom::Inspect` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Inspect {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| InspectDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys = vec![
            "inspect.title".to_string(),
            "inspect.description".into(),
            "inspect.scanning".into(),
            "inspect.clean".into(),
            "inspect.count".into(),
            "inspect.showItems".into(),
            "inspect.remove".into(),
            "inspect.rescan".into(),
            "inspect.hiddenTextNote".into(),
            "inspect.item.page".into(),
            "inspect.item.chars".into(),
        ];
        for s in [Severity::Info, Severity::Warn, Severity::Risk] {
            keys.push(severity_key(s).into());
        }
        for c in crate::inspect_model::INSPECT_CATEGORIES {
            keys.push(format!("inspect.cat.{c}"));
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
