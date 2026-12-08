//! Hộp thoại "Thư viện chữ ký & con dấu" viết tay (TASKS_RUST R6.07, R6.10; FEATURES I19–I23).
//!
//! Ảnh chữ ký, con dấu, chữ ký tắt và logo lưu mã hóa bằng mật khẩu của app (`sig_vault`, D98): lần đầu đặt
//! mật khẩu, các lần sau nhập mật khẩu để mở. Mở thì xem danh sách có ảnh thu nhỏ, thêm ảnh từ file PNG hoặc
//! JPG (chuyển thành PNG, thu nhỏ nếu quá lớn), đổi tên, xóa. Đóng hộp thoại là khóa lại (khóa dữ liệu bị xóa
//! khỏi bộ nhớ khi `Vault` bị hủy).
//!
//! Chữ ký gõ: nhập chữ rồi "Tạo từ chữ" (lõi `image.textSignature`, font Be Vietnam Pro đi kèm).
//!
//! Chưa có: font viết tay tự chọn, chỉnh tham số tách nền và làm sạch, đổi mật khẩu,
//! Windows Hello. Logic thuần ở `sig_library.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use chef_ui::button::{Button, Size, Variant};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::{TextInput, TextInputEvent};
use gpui::{
    AnyView, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    RenderImage, Subscription, Window, div, img, prelude::*, px, rgba,
};

use crate::custom_dialogs::{self, Custom};
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, spawn_job, wire,
};
use crate::sig_library::{self, KINDS, LibError, Library, MAX_ITEMS};
use crate::sig_vault::{KdfParams, MIN_PASSWORD_CHARS, Vault, VaultError};
use crate::viewer::Viewer;

/// Khung ảnh thu nhỏ trong danh sách (pixel).
const THUMB_W: u32 = 96;
const THUMB_H: u32 = 40;

pub struct SigLibraryDialog {
    ctx: ProcessContext,
    vault: Vault,
    lib: Library,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    name: Entity<TextInput>,
    /// Chữ ký gõ (I19): chữ nhập và nút tạo; lõi dựng ảnh bằng `image.textSignature`.
    typed: Entity<TextInput>,
    pad: Entity<crate::sig_draw::DrawPad>,
    pad_clear_focus: FocusHandle,
    pad_save_focus: FocusHandle,
    type_focus: FocusHandle,
    kind: usize,
    selected: Option<usize>,
    thumbs: HashMap<String, Arc<RenderImage>>,
    message: Option<String>,
    error: bool,
    kind_focus: Vec<FocusHandle>,
    add_focus: FocusHandle,
    rename_focus: FocusHandle,
    delete_focus: FocusHandle,
    bg_focus: FocusHandle,
    clean_focus: FocusHandle,
    lock_focus: FocusHandle,
    row_focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for SigLibraryDialog {}

impl ProcessView for SigLibraryDialog {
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

/// Giai đoạn của hộp thoại, suy ra từ kho.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Chưa có kho: đặt mật khẩu.
    Create,
    /// Có kho, đang khóa: nhập mật khẩu.
    Locked,
    /// Đã mở khóa.
    Open,
}

pub fn phase_of(exists: bool, unlocked: bool) -> Phase {
    match (exists, unlocked) {
        (false, _) => Phase::Create,
        (true, false) => Phase::Locked,
        (true, true) => Phase::Open,
    }
}

/// Kiểm mật khẩu khi tạo kho: đủ dài và nhập lại khớp. `Err` là khóa i18n.
pub fn check_new_password(password: &str, confirm: &str) -> Result<(), &'static str> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err("lib.vault.tooShort");
    }
    if password != confirm {
        return Err("lib.vault.mismatch");
    }
    Ok(())
}

/// Thông điệp lỗi (đã dịch) của một lỗi kho.
fn vault_message(e: &VaultError) -> String {
    match e {
        VaultError::WrongPassword => t("lib.vault.wrong"),
        VaultError::Locked => t("lib.vault.locked"),
        VaultError::Tampered => t("lib.vault.tampered"),
        VaultError::Invalid(_) | VaultError::NotCreated | VaultError::Io(_) => {
            t_with("lib.vault.error", &[("error", &format!("{e:?}"))])
        }
    }
}

fn lib_message(e: &LibError) -> String {
    match e {
        LibError::Full => t_with("lib.full", &[("max", &MAX_ITEMS.to_string())]),
        LibError::BadImage(msg) => t_with("lib.badImage", &[("error", msg)]),
        LibError::Vault(v) => vault_message(v),
        LibError::Io(msg) => t_with("lib.vault.error", &[("error", msg)]),
    }
}

impl SigLibraryDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let dir = crate::settings::user_data_dir().join("library");
        let secure = |cx: &mut Context<Self>, placeholder: String| {
            cx.new(|cx| {
                let mut input = TextInput::new(cx, placeholder);
                input.set_secure(true, cx);
                input
            })
        };
        let password = secure(cx, t("lib.vault.password"));
        let confirm = secure(cx, t("lib.vault.confirm"));
        let name = cx.new(|cx| TextInput::new(cx, t("lib.nameLabel")));
        let typed = cx.new(|cx| TextInput::new(cx, t("lib.typePlaceholder")));
        let pad = cx.new(|_| crate::sig_draw::DrawPad::new(ctx.dark));
        // Enter trong ô mật khẩu là bấm nút chính.
        let enter = |this: &mut SigLibraryDialog,
                     _input: Entity<TextInput>,
                     ev: &TextInputEvent,
                     cx: &mut Context<SigLibraryDialog>| {
            if matches!(ev, TextInputEvent::Submit) {
                this.primary(cx);
            }
        };
        let subs = vec![
            cx.subscribe(&password, enter),
            cx.subscribe(&confirm, enter),
        ];
        Self {
            ctx,
            vault: Vault::new(dir.clone()),
            lib: Library::load(dir),
            password,
            confirm,
            name,
            typed,
            pad,
            pad_clear_focus: cx.focus_handle(),
            pad_save_focus: cx.focus_handle(),
            type_focus: cx.focus_handle(),
            kind: 0,
            selected: None,
            thumbs: HashMap::new(),
            message: None,
            error: false,
            kind_focus: (0..KINDS.len()).map(|_| cx.focus_handle()).collect(),
            add_focus: cx.focus_handle(),
            rename_focus: cx.focus_handle(),
            delete_focus: cx.focus_handle(),
            bg_focus: cx.focus_handle(),
            clean_focus: cx.focus_handle(),
            lock_focus: cx.focus_handle(),
            row_focus: (0..MAX_ITEMS).map(|_| cx.focus_handle()).collect(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    fn phase(&self) -> Phase {
        phase_of(self.vault.exists(), self.vault.is_unlocked())
    }

    fn say(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.message = Some(text);
        self.error = error;
        cx.notify();
    }

    /// Nút chính của hộp thoại: tạo kho, mở khóa, hoặc thêm ảnh (theo giai đoạn).
    fn primary(&mut self, cx: &mut Context<Self>) {
        match self.phase() {
            Phase::Create => self.create_vault(cx),
            Phase::Locked => self.unlock(cx),
            Phase::Open => self.add_from_file(cx),
        }
    }

    fn clear_passwords(&mut self, cx: &mut Context<Self>) {
        for input in [&self.password, &self.confirm] {
            input.update(cx, |i, cx| i.set_text("", cx));
        }
    }

    fn create_vault(&mut self, cx: &mut Context<Self>) {
        let password = self.password.read(cx).text().to_string();
        let confirm = self.confirm.read(cx).text().to_string();
        if let Err(key) = check_new_password(&password, &confirm) {
            let text = if key == "lib.vault.tooShort" {
                t_with(key, &[("min", &MIN_PASSWORD_CHARS.to_string())])
            } else {
                t(key)
            };
            self.say(text, true, cx);
            return;
        }
        let _ = std::fs::create_dir_all(self.lib.dir());
        match self.vault.create(&password, KdfParams::DEFAULT) {
            Ok(()) => {
                self.clear_passwords(cx);
                self.say(t("lib.vault.created"), false, cx);
            }
            Err(e) => self.say(vault_message(&e), true, cx),
        }
    }

    fn unlock(&mut self, cx: &mut Context<Self>) {
        let password = self.password.read(cx).text().to_string();
        match self.vault.unlock(&password) {
            Ok(()) => {
                self.clear_passwords(cx);
                self.lib = Library::load(self.lib.dir().to_path_buf());
                self.load_thumbs();
                self.message = None;
                cx.notify();
            }
            Err(e) => self.say(vault_message(&e), true, cx),
        }
    }

    fn lock(&mut self, cx: &mut Context<Self>) {
        self.vault.lock();
        self.thumbs.clear();
        self.selected = None;
        self.say(t("lib.vault.lockedNow"), false, cx);
    }

    /// Giải mã và dựng ảnh thu nhỏ cho mọi mục (mục hỏng thì bỏ qua ảnh, vẫn hiện tên).
    fn load_thumbs(&mut self) {
        self.thumbs.clear();
        let ids: Vec<String> = self.lib.items.iter().map(|i| i.id.clone()).collect();
        for id in ids {
            self.load_thumb(&id);
        }
    }

    fn load_thumb(&mut self, id: &str) {
        let Ok(png) = self.lib.read(&self.vault, id) else {
            return;
        };
        let Ok((w, h, bgra)) = sig_library::thumbnail_bgra(&png, THUMB_W, THUMB_H) else {
            return;
        };
        if let Some(buffer) = image::RgbaImage::from_raw(w, h, bgra) {
            self.thumbs.insert(
                id.to_string(),
                Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])),
            );
        }
    }

    fn add_from_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = crate::dialogs::open_image(self.ctx.initial_dir.as_deref()) else {
            return;
        };
        let too_big = std::fs::metadata(&path)
            .map(|m| m.len() > sig_library::MAX_SOURCE_BYTES)
            .unwrap_or(false);
        if too_big {
            self.say(t("lib.tooBig"), true, cx);
            return;
        }
        let result = std::fs::read(&path)
            .map_err(|e| LibError::Io(e.to_string()))
            .and_then(|bytes| sig_library::to_png(&bytes).map_err(LibError::BadImage))
            .and_then(|png| {
                let typed = self.name.read(cx).text().to_string();
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let name = if typed.trim().is_empty() { stem } else { typed };
                self.lib.add(
                    &self.vault,
                    &png,
                    &name,
                    KINDS[self.kind.min(KINDS.len() - 1)],
                    &t("lib.defaultName"),
                )
            });
        match result {
            Ok(id) => {
                self.load_thumb(&id);
                self.selected = self.lib.items.iter().position(|i| i.id == id);
                self.name.update(cx, |i, cx| i.set_text("", cx));
                self.say(t("lib.added"), false, cx);
            }
            Err(e) => self.say(lib_message(&e), true, cx),
        }
    }

    fn temp_png(prefix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ))
    }

    /// Tạo chữ ký từ chữ đã gõ: lõi vẽ ảnh PNG ra file tạm, rồi thêm vào thư viện và xóa file tạm.
    fn add_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.typed.read(cx).text().trim().to_string();
        if text.is_empty() || self.runner.running {
            return;
        }
        let output = Self::temp_png("chef-typed");
        let options = crate::sig_library_model::TypedOptions {
            text: text.clone(),
            ..Default::default()
        };
        let params = crate::sig_library_model::text_signature_params(
            &options,
            &output.display().to_string(),
        );
        self.make_item("image.textSignature", params, output, text, cx);
    }

    /// Lưu nét vẽ trong ô vẽ thành chữ ký: lõi dựng ảnh từ nét (`image.fromStrokes`).
    fn add_drawn(&mut self, cx: &mut Context<Self>) {
        if self.pad.read(cx).is_empty() || self.runner.running {
            return;
        }
        let output = Self::temp_png("chef-drawn");
        let params = crate::sig_library_model::from_strokes_params(
            self.pad.read(cx).strokes(),
            f64::from(crate::sig_draw::PAD_WIDTH),
            f64::from(crate::sig_draw::PAD_HEIGHT),
            &output.display().to_string(),
        );
        let label = {
            let typed = self.name.read(cx).text().trim().to_string();
            if typed.is_empty() {
                t("lib.drawnName")
            } else {
                typed
            }
        };
        self.make_item("image.fromStrokes", params, output, label, cx);
    }

    /// Chạy một thao tác dựng ảnh của lõi ra `output`, rồi niêm phong ảnh vào thư viện dưới tên `label`
    /// và xóa file tạm.
    fn make_item(
        &mut self,
        op: &'static str,
        params: serde_json::Value,
        output: std::path::PathBuf,
        label: String,
        cx: &mut Context<Self>,
    ) {
        // Việc độc lập với tài liệu đang mở.
        let mut ctx = self.ctx.clone();
        ctx.session_id = None;
        ctx.source = None;
        ctx.guard = None;
        self.say(t("lib.typing"), false, cx);
        let kind = KINDS[self.kind.min(KINDS.len() - 1)];
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            op,
            params,
            move |me, outcome, cx| {
                let result: Result<String, String> = match outcome {
                    Ok(_) => std::fs::read(&output)
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| sig_library::to_png(&bytes))
                        .and_then(|png| {
                            me.lib
                                .add(&me.vault, &png, &label, kind, &t("lib.defaultName"))
                                .map_err(|e| lib_message(&e))
                        }),
                    Err(JobFail::Cancelled) => Err(t("lib.typeCancelled")),
                    Err(JobFail::Failed(message)) => Err(message),
                };
                let _ = std::fs::remove_file(&output);
                match result {
                    Ok(id) => {
                        me.load_thumb(&id);
                        me.selected = me.lib.items.iter().position(|i| i.id == id);
                        if op == "image.textSignature" {
                            me.typed.update(cx, |i, cx| i.set_text("", cx));
                        } else {
                            me.pad.update(cx, |p, cx| p.clear(cx));
                        }
                        me.say(t("lib.added"), false, cx);
                    }
                    Err(message) => me.say(message, true, cx),
                }
            },
        );
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        if let Some(item) = self.lib.items.get(index) {
            let name = item.name.clone();
            self.name.update(cx, |i, cx| i.set_text(&name, cx));
        }
        cx.notify();
    }

    /// Xử lý ảnh của mục đang chọn bằng lõi (tách nền hoặc làm sạch): giải mã ra file tạm, chạy thao tác,
    /// rồi niêm phong kết quả thành một mục mới (mục gốc giữ nguyên). File tạm luôn bị xóa.
    fn process_selected(&mut self, cleanup: bool, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        if self.runner.running {
            return;
        }
        let png = match self.lib.read(&self.vault, &id) {
            Ok(b) => b,
            Err(e) => {
                self.say(lib_message(&e), true, cx);
                return;
            }
        };
        let (name, kind) = self
            .selected
            .and_then(|i| self.lib.items.get(i))
            .map(|i| (i.name.clone(), i.kind.clone()))
            .unwrap_or_default();
        let stamp = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let input = std::env::temp_dir().join(format!("chef-lib-in-{stamp}.png"));
        let output = std::env::temp_dir().join(format!("chef-lib-out-{stamp}.png"));
        if let Err(e) = std::fs::write(&input, &png) {
            self.say(e.to_string(), true, cx);
            return;
        }
        let (in_s, out_s) = (input.display().to_string(), output.display().to_string());
        let (op, params, suffix) = if cleanup {
            (
                "image.cleanup",
                crate::sig_library_model::cleanup_params(&Default::default(), &in_s, &out_s),
                t("lib.cleanSuffix"),
            )
        } else {
            (
                "image.removeBackground",
                crate::sig_library_model::remove_background_params(
                    &Default::default(),
                    &in_s,
                    &out_s,
                ),
                t("lib.bgSuffix"),
            )
        };
        let mut ctx = self.ctx.clone();
        ctx.session_id = None;
        ctx.source = None;
        ctx.guard = None;
        self.say(t("lib.processing"), false, cx);
        let kind = KINDS
            .iter()
            .copied()
            .find(|k| *k == kind)
            .unwrap_or(KINDS[0]);
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            op,
            params,
            move |me, outcome, cx| {
                let result: Result<String, String> = match outcome {
                    Ok(_) => std::fs::read(&output)
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| sig_library::to_png(&bytes))
                        .and_then(|png| {
                            let label = format!("{name} ({suffix})");
                            me.lib
                                .add(&me.vault, &png, &label, kind, &t("lib.defaultName"))
                                .map_err(|e| lib_message(&e))
                        }),
                    Err(JobFail::Cancelled) => Err(t("lib.typeCancelled")),
                    Err(JobFail::Failed(message)) => Err(message),
                };
                let _ = std::fs::remove_file(&input);
                let _ = std::fs::remove_file(&output);
                match result {
                    Ok(new_id) => {
                        me.load_thumb(&new_id);
                        me.selected = me.lib.items.iter().position(|i| i.id == new_id);
                        me.say(t("lib.added"), false, cx);
                    }
                    Err(message) => me.say(message, true, cx),
                }
            },
        );
    }

    fn rename_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        let typed = self.name.read(cx).text().to_string();
        match self.lib.rename(&id, &typed) {
            Ok(_) => self.say(t("lib.renamed"), false, cx),
            Err(e) => self.say(lib_message(&e), true, cx),
        }
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        match self.lib.remove(&id) {
            Ok(_) => {
                self.thumbs.remove(&id);
                self.selected = None;
                self.name.update(cx, |i, cx| i.set_text("", cx));
                self.say(t("lib.deleted"), false, cx);
            }
            Err(e) => self.say(lib_message(&e), true, cx),
        }
    }

    fn selected_id(&self) -> Option<String> {
        self.selected
            .and_then(|i| self.lib.items.get(i))
            .map(|i| i.id.clone())
    }

    fn kind_label(kind: &str) -> String {
        t(&format!("lib.kind.{kind}"))
    }
}

impl Render for SigLibraryDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let accent = chef_ui::button::pack(if dark {
            chef_theme::dark::C_ACCENT
        } else {
            chef_theme::light::C_ACCENT
        });
        let phase = self.phase();
        let mut order: Vec<FocusHandle> = Vec::new();
        let mut main = div().flex().flex_col().w_full().gap(px(10.));

        match phase {
            Phase::Create | Phase::Locked => {
                main = main.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t(if phase == Phase::Create {
                            "lib.vault.createHint"
                        } else {
                            "lib.vault.unlockHint"
                        })),
                );
                main = main.child(
                    TextField::new(
                        "lib-password",
                        t("lib.vault.password"),
                        self.password.clone(),
                    )
                    .dark(dark),
                );
                order.push(self.password.read(cx).focus_handle(cx));
                if phase == Phase::Create {
                    main = main.child(
                        TextField::new("lib-confirm", t("lib.vault.confirm"), self.confirm.clone())
                            .dark(dark),
                    );
                    order.push(self.confirm.read(cx).focus_handle(cx));
                }
            }
            Phase::Open => {
                let kind_items: Vec<ToggleItem> = KINDS
                    .iter()
                    .enumerate()
                    .map(|(i, k)| {
                        ToggleItem::new(
                            ("lib-kind", i as u32),
                            self.kind_focus[i].clone(),
                            Self::kind_label(k),
                        )
                    })
                    .collect();
                let kind_entity = entity.clone();
                main = main
                    .child(
                        ToggleGroup::new("lib-kind", t("lib.kindLabel"), kind_items)
                            .selected(self.kind)
                            .dark(dark)
                            .on_change(move |i, _, cx| {
                                kind_entity.update(cx, |me, cx| {
                                    me.kind = i;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        TextField::new("lib-name", t("lib.nameLabel"), self.name.clone())
                            .dark(dark),
                    );
                order.extend(self.kind_focus.iter().cloned());
                order.push(self.name.read(cx).focus_handle(cx));
                let (add_e, rename_e, delete_e, lock_e) = (
                    entity.clone(),
                    entity.clone(),
                    entity.clone(),
                    entity.clone(),
                );
                let type_e = entity.clone();
                let bg_e = entity.clone();
                let clean_e = entity.clone();
                let has_sel = self.selected.is_some();
                main = main.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            Button::new("lib-add", self.add_focus.clone())
                                .label(t("lib.fromImage"))
                                .variant(Variant::Primary)
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    add_e.update(cx, |me, cx| me.add_from_file(cx))
                                }),
                        )
                        .child(
                            Button::new("lib-rename", self.rename_focus.clone())
                                .label(t("lib.rename"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(!has_sel)
                                .on_click(move |_, _, cx| {
                                    rename_e.update(cx, |me, cx| me.rename_selected(cx))
                                }),
                        )
                        .child(
                            Button::new("lib-delete", self.delete_focus.clone())
                                .label(t("lib.delete"))
                                .variant(Variant::Danger)
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(!has_sel)
                                .on_click(move |_, _, cx| {
                                    delete_e.update(cx, |me, cx| me.delete_selected(cx))
                                }),
                        )
                        .child(
                            Button::new("lib-bg", self.bg_focus.clone())
                                .label(t("lib.removeBg"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(!has_sel || self.runner.running)
                                .on_click(move |_, _, cx| {
                                    bg_e.update(cx, |me, cx| me.process_selected(false, cx))
                                }),
                        )
                        .child(
                            Button::new("lib-clean", self.clean_focus.clone())
                                .label(t("lib.cleanUp"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(!has_sel || self.runner.running)
                                .on_click(move |_, _, cx| {
                                    clean_e.update(cx, |me, cx| me.process_selected(true, cx))
                                }),
                        )
                        .child(
                            Button::new("lib-lock", self.lock_focus.clone())
                                .label(t("lib.vault.lock"))
                                .variant(Variant::Ghost)
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| lock_e.update(cx, |me, cx| me.lock(cx))),
                        ),
                );
                order.push(self.add_focus.clone());
                order.push(self.rename_focus.clone());
                order.push(self.delete_focus.clone());
                order.push(self.bg_focus.clone());
                order.push(self.clean_focus.clone());
                order.push(self.lock_focus.clone());

                main = main
                    .child(
                        TextField::new("lib-typed", t("lib.type"), self.typed.clone()).dark(dark),
                    )
                    .child(
                        div().flex().child(
                            Button::new("lib-type-run", self.type_focus.clone())
                                .label(t("lib.typeCreate"))
                                .size(Size::Sm)
                                .dark(dark)
                                .disabled(self.runner.running)
                                .on_click(move |_, _, cx| {
                                    type_e.update(cx, |me, cx| me.add_typed(cx))
                                }),
                        ),
                    );
                order.push(self.typed.read(cx).focus_handle(cx));
                order.push(self.type_focus.clone());
                let (clear_e, save_e) = (entity.clone(), entity.clone());
                let pad_empty = self.pad.read(cx).is_empty();
                main = main
                    .child(
                        div()
                            .text_size(px(chef_theme::shared::TEXT_MD))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("lib.draw")),
                    )
                    .child(self.pad.clone())
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("lib-pad-save", self.pad_save_focus.clone())
                                    .label(t("lib.drawSave"))
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .disabled(pad_empty || self.runner.running)
                                    .on_click(move |_, _, cx| {
                                        save_e.update(cx, |me, cx| me.add_drawn(cx))
                                    }),
                            )
                            .child(
                                Button::new("lib-pad-clear", self.pad_clear_focus.clone())
                                    .label(t("lib.drawClear"))
                                    .variant(Variant::Ghost)
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .disabled(pad_empty)
                                    .on_click(move |_, _, cx| {
                                        clear_e.update(cx, |me, cx| {
                                            me.pad.update(cx, |p, cx| p.clear(cx))
                                        })
                                    }),
                            ),
                    );
                order.push(self.pad_save_focus.clone());
                order.push(self.pad_clear_focus.clone());
                main = main.child(
                    div()
                        .text_size(px(chef_theme::shared::TEXT_MD))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t("lib.listLabel")),
                );
                if self.lib.items.is_empty() {
                    main = main
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(t("lib.emptyTitle")),
                        )
                        .child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(t("lib.emptyText")),
                        );
                }
                for (i, item) in self.lib.items.iter().enumerate() {
                    let row_e = entity.clone();
                    let selected = self.selected == Some(i);
                    let thumb = match self.thumbs.get(&item.id) {
                        Some(image) => img(image.clone())
                            .w(px(THUMB_W as f32))
                            .h(px(THUMB_H as f32))
                            .into_any_element(),
                        None => div()
                            .w(px(THUMB_W as f32))
                            .h(px(THUMB_H as f32))
                            .into_any_element(),
                    };
                    main = main.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .p(px(6.))
                            .border_1()
                            .border_color(rgba(if selected { accent } else { colors.border }))
                            .rounded(px(8.))
                            .child(thumb)
                            .child(
                                Button::new(
                                    ElementId::NamedInteger("lib-row".into(), i as u64),
                                    self.row_focus[i].clone(),
                                )
                                .label(format!("{} · {}", item.name, Self::kind_label(&item.kind)))
                                .variant(if selected {
                                    Variant::Secondary
                                } else {
                                    Variant::Ghost
                                })
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    row_e.update(cx, |me, cx| me.select(i, cx))
                                }),
                            ),
                    );
                    order.push(self.row_focus[i].clone());
                }
            }
        }
        if let Some(message) = self.message.clone() {
            main = main.child(
                div()
                    .id("lib-message")
                    .text_size(px(small))
                    .text_color(rgba(if self.error {
                        colors.danger
                    } else {
                        colors.muted
                    }))
                    .child(message),
            );
        }

        let run_label = match phase {
            Phase::Create => t("lib.vault.create"),
            Phase::Locked => t("lib.vault.unlock"),
            Phase::Open => t("lib.fromImage"),
        };
        let dialog = TaskDialog::new("lib-dialog", t("lib.title"), dark)
            .icon("icons/image.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("lib.description"))
            .child(main)
            .run_label(run_label)
            .can_run(true)
            .tab_order(order);
        wire(dialog, self, cx, Self::primary)
    }
}

/// Mở hộp thoại thư viện. Chỉ `Custom::SigLibrary` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::SigLibrary {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| SigLibraryDialog::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_follows_vault_state() {
        assert_eq!(phase_of(false, false), Phase::Create);
        assert_eq!(phase_of(true, false), Phase::Locked);
        assert_eq!(phase_of(true, true), Phase::Open);
    }

    #[test]
    fn new_password_must_be_long_and_match() {
        assert_eq!(check_new_password("abc", "abc"), Err("lib.vault.tooShort"));
        assert_eq!(
            check_new_password("matkhau1", "matkhau2"),
            Err("lib.vault.mismatch")
        );
        assert_eq!(check_new_password("matkhau1", "matkhau1"), Ok(()));
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "lib.title",
            "lib.description",
            "lib.fromImage",
            "lib.rename",
            "lib.delete",
            "lib.listLabel",
            "lib.emptyTitle",
            "lib.emptyText",
            "lib.kindLabel",
            "lib.nameLabel",
            "lib.defaultName",
            "lib.kind.signature",
            "lib.kind.stamp",
            "lib.kind.initials",
            "lib.kind.logo",
            "lib.vault.password",
            "lib.vault.confirm",
            "lib.vault.createHint",
            "lib.vault.unlockHint",
            "lib.vault.create",
            "lib.vault.unlock",
            "lib.vault.lock",
            "lib.vault.lockedNow",
            "lib.vault.created",
            "lib.vault.wrong",
            "lib.vault.locked",
            "lib.vault.tampered",
            "lib.vault.tooShort",
            "lib.vault.mismatch",
            "lib.vault.error",
            "lib.full",
            "lib.badImage",
            "lib.tooBig",
            "lib.added",
            "lib.renamed",
            "lib.deleted",
            "lib.typing",
            "lib.draw",
            "lib.drawSave",
            "lib.drawClear",
            "lib.drawnName",
            "lib.processing",
            "lib.removeBg",
            "lib.cleanUp",
            "lib.bgSuffix",
            "lib.cleanSuffix",
            "lib.typeCreate",
            "lib.typeCancelled",
            "lib.typePlaceholder",
            "lib.type",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
