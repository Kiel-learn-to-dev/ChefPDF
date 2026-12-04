//! Hộp thoại "Che thông tin mật" viết tay (TASKS_RUST R5.49; FEATURES J6): chọn loại thông tin dựng sẵn
//! (CCCD, điện thoại, email, tài khoản, mã số thuế, ngày) và một ô chữ cụ thể, `redact.find` liệt kê
//! theo nhóm (tích cả nhóm, vì bỏ sót một lần xuất hiện làm bước kiểm chứng báo còn chữ), rồi
//! `redact.apply` qua `ApplyRevision` (có hoàn tác cho tới khi lưu). Logic thuần ở `redact_model.rs`.
//!
//! Chưa có: vùng che vẽ tay bằng kéo khung, biểu thức chính quy, chọn từng vị trí riêng lẻ, hộp xác
//! nhận riêng (cảnh báo xóa vĩnh viễn luôn hiện), hiển thị kết quả kiểm chứng (hộp thoại đóng khi áp
//! revision; lỗi `REDACTION_VERIFY_FAILED` do viewer báo).

use chef_ui::button::{Button, Size};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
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
use crate::redact_model::{
    ApplyChoices, Builtin, Match, MatchGroup, PatternProblem, RedactForm, apply_params,
    default_selection, form_patterns, group_matches, new_custom_row, read_matches,
    set_group_checked, unselected_count,
};
use crate::viewer::Viewer;

pub struct RedactDialog {
    ctx: ProcessContext,
    builtins: [bool; 6],
    custom: Entity<TextInput>,
    ignore_diacritics: bool,
    also_metadata: bool,
    /// None: chưa tìm.
    matches: Option<Vec<Match>>,
    /// Mẫu của lần tìm gần nhất (lõi tìm lại để kiểm chứng).
    patterns: Vec<Value>,
    selected: Vec<String>,
    error: Option<String>,
    find_focus: FocusHandle,
    builtin_focus: Vec<FocusHandle>,
    diacritics_focus: FocusHandle,
    metadata_focus: FocusHandle,
    group_focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for RedactDialog {}

impl ProcessView for RedactDialog {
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

fn pages_text(group: &MatchGroup) -> String {
    group
        .pages
        .iter()
        .map(|p| (p + 1).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

impl RedactDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let custom = text_entity(cx, &mut subs, "", t("redact.custom.value"));
        Self {
            ctx,
            builtins: RedactForm::default().builtins,
            custom,
            ignore_diacritics: true,
            also_metadata: true,
            matches: None,
            patterns: Vec::new(),
            selected: Vec::new(),
            error: None,
            find_focus: cx.focus_handle(),
            builtin_focus: Builtin::ALL.iter().map(|_| cx.focus_handle()).collect(),
            diacritics_focus: cx.focus_handle(),
            metadata_focus: cx.focus_handle(),
            group_focus: Vec::new(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn form(&self, cx: &gpui::App) -> RedactForm {
        let mut row = new_custom_row("custom", false);
        row.value = self.custom.read(cx).text().to_string();
        row.ignore_diacritics = self.ignore_diacritics;
        RedactForm {
            builtins: self.builtins,
            custom: vec![row],
        }
    }

    /// `redact.find` trên phiên; không đổi tài liệu.
    fn find(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let patterns = match form_patterns(&self.form(cx), &|_| true) {
            Ok(p) => p,
            Err(PatternProblem::Empty) | Err(PatternProblem::Regex(_)) => {
                self.error = Some(t("redact.nothing"));
                cx.notify();
                return;
            }
        };
        self.error = None;
        self.patterns = patterns.clone();
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "redact.find",
            json!({ "patterns": patterns }),
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let list = read_matches(&ok.data);
                        me.selected = default_selection(&list);
                        me.group_focus = group_matches(&list)
                            .iter()
                            .map(|_| cx.focus_handle())
                            .collect();
                        me.matches = Some(list);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => me.error = Some(message),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn set_group(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        let Some(list) = &self.matches else { return };
        let groups = group_matches(list);
        if let Some(group) = groups.get(index) {
            self.selected = set_group_checked(&self.selected, group, on);
            cx.notify();
        }
    }

    fn params(&self) -> Option<Value> {
        apply_params(&ApplyChoices {
            patterns: &self.patterns,
            match_ids: &self.selected,
            areas: &[],
            fill: "#000000",
            also_metadata: self.also_metadata,
            remove_from_annotations: true,
        })
    }

    fn can_run(&self) -> bool {
        !self.runner.running && self.params().is_some()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run() {
            return;
        }
        if let Some(params) = self.params() {
            cx.emit(ProcessEvent::ApplyRevision {
                op_id: "redact.apply",
                params,
            });
        }
    }
}

impl Render for RedactDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let state = |on: bool| {
            if on {
                CheckState::Checked
            } else {
                CheckState::Unchecked
            }
        };

        let mut main = div().flex().flex_col().w_full().gap(px(12.));
        main = main.child(
            div()
                .text_size(px(small))
                .text_color(rgba(colors.danger))
                .child(t("redact.warning")),
        );
        main = main.child(div().text_size(px(small)).child(t("redact.patterns.title")));
        for (index, kind) in Builtin::ALL.iter().enumerate() {
            let on = entity.clone();
            main = main.child(
                Checkbox::new(
                    ("redact-builtin", index as u32),
                    self.builtin_focus[index].clone(),
                    t(&format!("redact.patterns.{}", kind.as_str())),
                    state(self.builtins[index]),
                )
                .dark(dark)
                .on_change(move |s, _, cx| {
                    let checked = *s == CheckState::Checked;
                    on.update(cx, |me, cx| {
                        me.builtins[index] = checked;
                        cx.notify();
                    });
                }),
            );
        }
        let on_dia = entity.clone();
        main = main
            .child(
                TextField::new(
                    "redact-custom",
                    t("redact.custom.title"),
                    self.custom.clone(),
                )
                .dark(dark),
            )
            .child(
                Checkbox::new(
                    "redact-diacritics",
                    self.diacritics_focus.clone(),
                    t("redact.custom.ignoreDiacritics"),
                    state(self.ignore_diacritics),
                )
                .dark(dark)
                .on_change(move |s, _, cx| {
                    let checked = *s == CheckState::Checked;
                    on_dia.update(cx, |me, cx| {
                        me.ignore_diacritics = checked;
                        cx.notify();
                    });
                }),
            );
        let on_find = entity.clone();
        main = main.child(
            div().flex().child(
                Button::new("redact-find", self.find_focus.clone())
                    .label(if self.runner.running {
                        t("redact.finding")
                    } else {
                        t("redact.find")
                    })
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running)
                    .on_click(move |_, _, cx| on_find.update(cx, |me, cx| me.find(cx))),
            ),
        );

        let mut order = vec![self.find_focus.clone()];
        order.extend(self.builtin_focus.iter().cloned());
        order.push(self.diacritics_focus.clone());

        if let Some(list) = &self.matches {
            if list.is_empty() {
                main = main.child(div().text_size(px(small)).child(t("redact.none")));
            } else {
                main = main.child(div().text_size(px(small)).child(t_with(
                    "redact.results",
                    &[("count", &list.len().to_string())],
                )));
                for (index, group) in group_matches(list).iter().enumerate() {
                    let checked = group.ids.iter().all(|id| self.selected.contains(id));
                    let on = entity.clone();
                    let focus = self.group_focus[index].clone();
                    order.push(focus.clone());
                    let sample = list
                        .iter()
                        .find(|m| m.pattern == group.pattern)
                        .map(|m| m.text.clone())
                        .unwrap_or_default();
                    let label = format!(
                        "{} · {}",
                        t(&format!("redact.patterns.{}", group.pattern)),
                        t_with(
                            "redact.groupCount",
                            &[
                                ("count", &group.count.to_string()),
                                ("pages", &pages_text(group)),
                            ],
                        )
                    );
                    main = main
                        .child(
                            Checkbox::new(
                                ("redact-group", index as u32),
                                focus,
                                label,
                                state(checked),
                            )
                            .dark(dark)
                            .on_change(move |s, _, cx| {
                                let on_state = *s == CheckState::Checked;
                                on.update(cx, |me, cx| me.set_group(index, on_state, cx));
                            }),
                        )
                        .child(
                            div()
                                .pl(px(28.))
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(sample),
                        );
                }
                let missed = unselected_count(list, &self.selected);
                if missed > 0 {
                    main = main.child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.danger))
                            .child(t_with(
                                "redact.unchecked",
                                &[("count", &missed.to_string())],
                            )),
                    );
                }
                main = main.child(div().text_size(px(small)).child(t("redact.allOccurrences")));
            }
        }
        let on_meta = entity.clone();
        main = main.child(
            Checkbox::new(
                "redact-metadata",
                self.metadata_focus.clone(),
                t("redact.alsoMetadata"),
                state(self.also_metadata),
            )
            .dark(dark)
            .on_change(move |s, _, cx| {
                let checked = *s == CheckState::Checked;
                on_meta.update(cx, |me, cx| {
                    me.also_metadata = checked;
                    cx.notify();
                });
            }),
        );
        order.push(self.metadata_focus.clone());
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        let dialog = TaskDialog::new("redact-dialog", t("redact.title"), dark)
            .icon("icons/scan-search.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t_with(
                "redact.description",
                &[("name", &self.ctx.file_name)],
            ))
            .child(main)
            .run_label(t_with(
                "redact.apply",
                &[("count", &self.selected.len().to_string())],
            ))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại che thông tin. Chỉ `Custom::Redact` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Redact {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| RedactDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keys_exist_in_both_languages() {
        let mut keys: Vec<String> = [
            "title",
            "description",
            "warning",
            "find",
            "finding",
            "none",
            "results",
            "groupCount",
            "unchecked",
            "allOccurrences",
            "alsoMetadata",
            "apply",
            "nothing",
            "custom.title",
            "custom.value",
            "custom.ignoreDiacritics",
            "patterns.title",
        ]
        .iter()
        .map(|k| format!("redact.{k}"))
        .collect();
        for b in Builtin::ALL {
            keys.push(format!("redact.patterns.{}", b.as_str()));
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
