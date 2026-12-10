//! Hộp thoại "Mật khẩu & quyền" viết tay (TASKS_RUST R5.44, R5.45; FEATURES J1, J2): mật khẩu mở file và
//! mật khẩu quyền (nhập lại, hiện/ẩn, độ mạnh), bảng 8 quyền của người đọc, và "Gỡ bảo vệ".
//!
//! Chạy qua `ApplyRevision` (`security.encrypt` / `security.decrypt`): lõi ghi nhận để áp khi lưu. Mật khẩu
//! chỉ nằm trong ô nhập của hộp thoại này; không ghi đĩa, không vào nhật ký (`PasswordForm` ẩn trong
//! `Debug`). Logic thuần ở `security_model.rs`.
//!
//! Chưa có: ghi chú "đang được bảo vệ" / "có thay đổi bảo vệ chưa lưu" (viewer chưa đưa hai cờ này vào
//! `ProcessContext`). Tài liệu đã ký số bị viewer chặn trước khi mở hộp thoại.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, ProcessContext, ProcessEvent, ProcessView, Runner, text_entity, wire,
};
use crate::security_model::{
    PERMISSION_KEYS, PasswordForm, PasswordIssue, Permissions, Strength, issue_key,
    password_strength, protection_params, validate_passwords,
};
use crate::viewer::Viewer;

fn strength_key(s: Strength) -> &'static str {
    match s {
        Strength::Empty => "security.level.empty",
        Strength::Weak => "security.level.weak",
        Strength::Fair => "security.level.fair",
        Strength::Strong => "security.level.strong",
    }
}

pub struct SecurityDialog {
    ctx: ProcessContext,
    user: Entity<TextInput>,
    user_confirm: Entity<TextInput>,
    owner: Entity<TextInput>,
    owner_confirm: Entity<TextInput>,
    /// Mật khẩu hiện tại, dùng khi gỡ bảo vệ (để trống: dùng mật khẩu đã mở file).
    current: Entity<TextInput>,
    perms: Permissions,
    show: bool,
    show_focus: FocusHandle,
    perm_focus: Vec<FocusHandle>,
    remove_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for SecurityDialog {}

impl ProcessView for SecurityDialog {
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

impl SecurityDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let mut secret = |cx: &mut Context<Self>| {
            let input = text_entity(cx, &mut subs, "", "");
            input.update(cx, |i, cx| i.set_secure(true, cx));
            input
        };
        let user = secret(cx);
        let user_confirm = secret(cx);
        let owner = secret(cx);
        let owner_confirm = secret(cx);
        let current = secret(cx);
        Self {
            ctx,
            user,
            user_confirm,
            owner,
            owner_confirm,
            current,
            perms: Permissions::ALL,
            show: false,
            show_focus: cx.focus_handle(),
            perm_focus: (0..PERMISSION_KEYS.len())
                .map(|_| cx.focus_handle())
                .collect(),
            remove_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn form(&self, cx: &gpui::App) -> PasswordForm {
        let text = |e: &Entity<TextInput>| e.read(cx).text().to_string();
        PasswordForm {
            user_password: text(&self.user),
            user_confirm: text(&self.user_confirm),
            owner_password: text(&self.owner),
            owner_confirm: text(&self.owner_confirm),
        }
    }

    fn set_show(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show = show;
        for input in [
            &self.user,
            &self.user_confirm,
            &self.owner,
            &self.owner_confirm,
        ] {
            input.update(cx, |i, cx| i.set_secure(!show, cx));
        }
        cx.notify();
    }

    fn set_permission(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        self.perms = self.perms.with(PERMISSION_KEYS[index], on);
        cx.notify();
    }

    fn can_run(&self, cx: &gpui::App) -> bool {
        !self.runner.running && validate_passwords(&self.form(cx), &self.perms).is_empty()
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let form = self.form(cx);
        if self.runner.running || !validate_passwords(&form, &self.perms).is_empty() {
            return;
        }
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "security.encrypt",
            params: protection_params(&form, &self.perms),
        });
    }

    /// Gỡ bảo vệ: mật khẩu gõ vào ô "hiện tại", nếu trống thì dùng mật khẩu đã mở file.
    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let typed = self.current.read(cx).text().to_string();
        let password = if typed.is_empty() {
            self.ctx.password.as_ref().map(|p| p.to_string())
        } else {
            Some(typed)
        };
        let params: Value = match password {
            Some(p) => json!({ "password": p }),
            None => json!({}),
        };
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "security.decrypt",
            params,
        });
    }
}

impl Render for SecurityDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let form = self.form(cx);
        let issues = validate_passwords(&form, &self.perms);
        let typed_any = !form.user_password.is_empty()
            || !form.owner_password.is_empty()
            || !form.user_confirm.is_empty();
        let strength = password_strength(if form.user_password.is_empty() {
            &form.owner_password
        } else {
            &form.user_password
        });

        let field = |id: &'static str, label: &str, input: &Entity<TextInput>| {
            TextField::new(id, label.to_string(), input.clone()).dark(dark)
        };
        let passwords = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(field("sec-user", &t("security.userPassword"), &self.user))
            .child(field(
                "sec-user-confirm",
                &t("security.userConfirm"),
                &self.user_confirm,
            ))
            .child(field(
                "sec-owner",
                &t("security.ownerPassword"),
                &self.owner,
            ))
            .child(field(
                "sec-owner-confirm",
                &t("security.ownerConfirm"),
                &self.owner_confirm,
            ));

        let on_show = entity.clone();
        let show_row = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                Checkbox::new(
                    "sec-show",
                    self.show_focus.clone(),
                    t("security.show"),
                    if self.show {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                )
                .dark(dark)
                .on_change(move |state, _, cx| {
                    let on = *state == CheckState::Checked;
                    on_show.update(cx, |me, cx| me.set_show(on, cx));
                }),
            )
            .child(div().text_size(px(small)).child(t_with(
                "security.strength",
                &[("level", &t(strength_key(strength)))],
            )));

        let mut perms = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_size(px(small)).child(t("security.permissions")));
        for (index, key) in PERMISSION_KEYS.iter().enumerate() {
            let on = self.perms.0[index];
            let disabled = *key == "printHighRes" && !self.perms.0[0];
            let target = entity.clone();
            perms = perms.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        Checkbox::new(
                            SharedString::from(format!("sec-perm-{index}")),
                            self.perm_focus[index].clone(),
                            t(&format!("security.perm.{key}")),
                            if on {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                        )
                        .dark(dark)
                        .disabled(disabled)
                        .on_change(move |state, _, cx| {
                            let on = *state == CheckState::Checked;
                            target.update(cx, |me, cx| me.set_permission(index, on, cx));
                        }),
                    )
                    .child(
                        div()
                            .pl(px(28.))
                            .text_size(px(small))
                            .child(t(&format!("security.perm.{key}Hint"))),
                    ),
            );
        }

        let issues_el = (typed_any && !issues.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(issues.iter().map(|i: &PasswordIssue| {
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.danger))
                        .child(t(issue_key(*i)))
                }))
        });

        let on_remove = entity;
        let remove = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                TextField::new(
                    "sec-remove",
                    t("security.removeLabel"),
                    self.current.clone(),
                )
                .dark(dark),
            )
            .child(div().text_size(px(small)).child(t("security.removeHint")))
            .child(
                Button::new("sec-remove-run", self.remove_focus.clone())
                    .label(t("security.remove"))
                    .variant(Variant::Danger)
                    .size(Size::Sm)
                    .dark(dark)
                    .disabled(self.runner.running)
                    .on_click(move |_, _, cx| {
                        on_remove.update(cx, |me, cx| me.remove(cx));
                    }),
            );

        let main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(14.))
            .child(passwords)
            .child(show_row)
            .child(perms)
            .children(issues_el)
            .child(remove)
            .child(div().text_size(px(small)).child(t("security.saveHint")));

        let mut order = vec![self.show_focus.clone()];
        order.extend(self.perm_focus.iter().cloned());
        order.push(self.remove_focus.clone());
        let dialog = TaskDialog::new("security-dialog", t("security.title"), dark)
            .icon("icons/lock.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("security.description"))
            .child(main)
            .run_label(t("security.apply"))
            .can_run(self.can_run(cx))
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại mật khẩu & quyền. Chỉ `Custom::Security` do module này xử lý (`Properties` rơi về hộp
/// thoại sinh từ schema cho tới khi có hộp thoại riêng).
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::Security {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| SecurityDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_key_exists_in_both_languages() {
        let mut keys: Vec<String> = [
            "security.title",
            "security.description",
            "security.userPassword",
            "security.userConfirm",
            "security.ownerPassword",
            "security.ownerConfirm",
            "security.show",
            "security.strength",
            "security.permissions",
            "security.apply",
            "security.remove",
            "security.removeLabel",
            "security.removeHint",
            "security.saveHint",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for k in PERMISSION_KEYS {
            keys.push(format!("security.perm.{k}"));
            keys.push(format!("security.perm.{k}Hint"));
        }
        for s in [
            Strength::Empty,
            Strength::Weak,
            Strength::Fair,
            Strength::Strong,
        ] {
            keys.push(strength_key(s).to_string());
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
