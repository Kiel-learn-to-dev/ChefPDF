//! Studio mẫu chữ ký viết tay (TASKS_RUST R6.11–R6.16; FEATURES I10–I18): danh sách mẫu, mẫu mới, nhân bản,
//! xóa (hỏi trước khi xóa mẫu mặc định), mẫu mặc định, xuất và nhập file, và chỉnh nội dung: tên, tiêu đề,
//! bố cục ảnh, dòng thông tin nào hiện, định dạng ngày giờ, cỡ chữ, căn ngang, chữ đậm, dấu ✓ hợp lệ và màu
//! của nó, viền, màu chữ và viền, nền, ảnh chữ ký và logo lấy từ thư viện chữ ký. Có khung xem trước gần
//! đúng (cùng công thức xếp chữ `layout_box`); bản chính do lõi vẽ khi ký.
//!
//! Danh sách lưu ở `settings.json` (`signTemplates`, `signTemplateDefault`), cùng dạng với bản Electron.
//! Ảnh và logo lưu là id mục thư viện (`libraryRefs.image`, `libraryRefs.logo`), không lưu đường dẫn; hộp
//! thoại ký giải mã chúng ra file tạm chỉ trong lúc ký. Chưa có: gắn mẫu với chứng thư (R6.12), xem thử bằng lõi. Logic thuần ở
//! `template_studio_model.rs` và `sign_template_*.rs`.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::Value;

use crate::custom_dialogs::{self, Custom};
use crate::process::{Colors, ProcessContext, ProcessEvent, ProcessView, Runner, wire};
use crate::settings_dialog::SettingsPanel;
use crate::sign_dialogs::DATE_FORMATS;
use crate::sign_template_model::{ALIGNS, LAYOUTS, parse_template_file, template_file_text};
use crate::sign_template_view::{
    ListError, MAX_TEMPLATES, add_entry, duplicate_entry, layout_box, remove_entry, render_rows,
    replace_entry, sample_values,
};
use crate::template_studio_model::{
    BACKGROUNDS, COLOR_CHOICES, FONT_SIZES, LIBRARY_CHOICES, STUDIO_SOURCES, Slot,
    background_index, color_index, entry_id, entry_name, entry_template, fresh_id, library_ref,
    line_enabled, new_entry, save_draft, set_background, set_border_color, set_check_color,
    set_line, set_size, set_text_color, size_index, slot_items, with_library_ref,
};

/// Hai ô thư viện của mẫu theo thứ tự hiển thị, với id điều khiển và khóa i18n.
const SLOTS: [(Slot, &str, &str, &str); 2] = [
    (Slot::Image, "tpl-libimage", "tpl.image", "tpl.imageEmpty"),
    (Slot::Logo, "tpl-logo", "tpl.logo", "tpl.logoEmpty"),
];
use crate::viewer::Viewer;

/// Cỡ khung xem trước: 50 × 20 mm theo điểm, phóng 2,2 lần.
const BOX_W: f64 = 142.0;
const BOX_H: f64 = 57.0;
const ZOOM: f64 = 2.2;

pub struct TemplateStudio {
    ctx: ProcessContext,
    entries: Vec<Value>,
    default_id: String,
    selected: Option<usize>,
    draft: Value,
    name: Entity<TextInput>,
    header: Entity<TextInput>,
    message: Option<String>,
    error: bool,
    /// Đã bấm Xóa một lần trên mẫu mặc định và đang chờ xác nhận.
    confirm_delete: bool,
    row_focus: Vec<FocusHandle>,
    layout_focus: Vec<FocusHandle>,
    line_focus: Vec<FocusHandle>,
    date_focus: Vec<FocusHandle>,
    size_focus: Vec<FocusHandle>,
    align_focus: Vec<FocusHandle>,
    flag_focus: Vec<FocusHandle>,
    tcolor_focus: Vec<FocusHandle>,
    bcolor_focus: Vec<FocusHandle>,
    ccolor_focus: Vec<FocusHandle>,
    bg_focus: Vec<FocusHandle>,
    /// Ảnh và logo của bản nháp (id mục thư viện, theo thứ tự `SLOTS`) và danh sách thư viện (chỉ đọc danh
    /// sách, không cần mở khóa).
    refs: [Option<String>; 2],
    library: Vec<crate::sig_library::Item>,
    slot_focus: [Vec<FocusHandle>; 2],
    new_focus: FocusHandle,
    dup_focus: FocusHandle,
    del_focus: FocusHandle,
    default_focus: FocusHandle,
    import_focus: FocusHandle,
    export_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
}

impl EventEmitter<ProcessEvent> for TemplateStudio {}

impl ProcessView for TemplateStudio {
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

/// Chỉ số của `value` trong `list` (0 khi không có).
fn index_of(list: &[&str], value: Option<&str>) -> usize {
    value
        .and_then(|v| list.iter().position(|x| *x == v))
        .unwrap_or(0)
}

fn date_index(template: &Value) -> usize {
    let pattern = template.get("dateFormat").and_then(Value::as_str);
    DATE_FORMATS
        .iter()
        .position(|(p, _)| Some(*p) == pattern)
        .unwrap_or(0)
}

fn list_message(e: &ListError) -> String {
    match e {
        ListError::Full => t("tpl.full"),
        _ => t_with("tpl.saveFailed", &[("max", &MAX_TEMPLATES.to_string())]),
    }
}

/// Khoảng giữa các cột, cỡ lớn nhất của dấu ✓ và phần bề rộng lớn nhất của logo (như `appearance.py`).
const GAP: f64 = 4.0;
const CHECK_MAX: f64 = 20.0;
const LOGO_MAX_SHARE: f64 = 0.3;

/// Cột của khung xem trước (điểm, gốc trên trái), chia như lõi: logo ở phải, dấu ✓ trước chữ.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PreviewColumns {
    /// Gốc và bề rộng truyền cho `layout_box` (đã cộng lề `padding` hai bên để vùng chữ khớp với lõi).
    text_x: f64,
    text_w: f64,
    /// (x, y, cạnh) của dấu ✓.
    check: Option<(f64, f64, f64)>,
    /// (x, y, rộng, cao) của logo.
    logo: Option<(f64, f64, f64, f64)>,
}

fn preview_columns(template: &Value, has_logo: bool) -> PreviewColumns {
    let pad = template
        .get("padding")
        .and_then(Value::as_f64)
        .unwrap_or(4.0);
    let border = template
        .pointer("/border/width")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let inset = pad + border;
    let (cw, ch) = (
        (BOX_W - 2.0 * inset).max(0.0),
        (BOX_H - 2.0 * inset).max(0.0),
    );
    let mut right = inset + cw;
    let logo = has_logo.then(|| {
        let w = ch.min(cw * LOGO_MAX_SHARE);
        right -= w + GAP;
        (inset + cw - w, inset, w, ch)
    });
    let (mut tx, mut tw) = (inset, right - inset);
    let slot = CHECK_MAX.min(ch * 0.7);
    let check = (template.get("checkmark").and_then(Value::as_bool) == Some(true)
        && tw > 2.0 * slot + GAP)
        .then(|| {
            let c = (tx, inset + (ch - slot) / 2.0, slot);
            tx += slot + GAP;
            tw -= slot + GAP;
            c
        });
    PreviewColumns {
        text_x: tx - pad,
        text_w: tw + 2.0 * pad,
        check,
        logo,
    }
}

/// `#RRGGBB` thành 0xRRGGBBFF.
fn parse_hex(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#')?;
    (h.len() == 6)
        .then(|| u32::from_str_radix(h, 16).ok())
        .flatten()
        .map(|v| (v << 8) | 0xFF)
}

impl TemplateStudio {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let (entries, default_id) = match ctx.settings.as_ref() {
            Some(s) => {
                let panel = s.read(cx);
                (panel.sign_templates(), panel.sign_template_default())
            }
            None => (Vec::new(), String::new()),
        };
        let handles = |cx: &mut Context<Self>, n: usize| -> Vec<FocusHandle> {
            (0..n).map(|_| cx.focus_handle()).collect()
        };
        Self {
            ctx,
            entries,
            default_id,
            selected: None,
            draft: Value::Null,
            name: cx.new(|cx| TextInput::new(cx, t("tpl.name"))),
            header: cx.new(|cx| TextInput::new(cx, t("tpl.header"))),
            message: None,
            error: false,
            confirm_delete: false,
            row_focus: handles(cx, MAX_TEMPLATES),
            layout_focus: handles(cx, LAYOUTS.len()),
            line_focus: handles(cx, STUDIO_SOURCES.len()),
            date_focus: handles(cx, DATE_FORMATS.len()),
            size_focus: handles(cx, FONT_SIZES.len()),
            align_focus: handles(cx, ALIGNS.len()),
            flag_focus: handles(cx, 4),
            tcolor_focus: handles(cx, COLOR_CHOICES.len()),
            bcolor_focus: handles(cx, COLOR_CHOICES.len()),
            ccolor_focus: handles(cx, COLOR_CHOICES.len()),
            bg_focus: handles(cx, BACKGROUNDS.len()),
            refs: [None, None],
            library: crate::sig_library::Library::load(
                crate::settings::user_data_dir().join("library"),
            )
            .items,
            slot_focus: [
                handles(cx, LIBRARY_CHOICES + 1),
                handles(cx, LIBRARY_CHOICES + 1),
            ],
            new_focus: cx.focus_handle(),
            dup_focus: cx.focus_handle(),
            del_focus: cx.focus_handle(),
            default_focus: cx.focus_handle(),
            import_focus: cx.focus_handle(),
            export_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
        }
    }

    fn say(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.message = Some(text);
        self.error = error;
        cx.notify();
    }

    /// Ghi danh sách và mẫu mặc định vào cài đặt.
    fn persist(&mut self, cx: &mut Context<Self>) {
        let (list, default_id) = (self.entries.clone(), self.default_id.clone());
        if let Some(settings) = self.ctx.settings.clone() {
            settings.update(cx, |panel: &mut SettingsPanel, cx| {
                panel.set_sign_templates(list, &default_id, cx)
            });
        }
    }

    fn select(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.confirm_delete = false;
        self.selected = index.filter(|i| *i < self.entries.len());
        match self.selected.and_then(|i| self.entries.get(i)) {
            Some(entry) => {
                self.draft = entry_template(entry);
                // Mục đã bị xóa khỏi thư viện thì coi như không có (lưu lại sẽ bỏ tham chiếu chết).
                for (k, (slot, ..)) in SLOTS.iter().enumerate() {
                    self.refs[k] = library_ref(entry, *slot)
                        .filter(|id| self.library.iter().any(|l| &l.id == id));
                }
                let name = entry_name(entry);
                let header = self
                    .draft
                    .get("header")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.name.update(cx, |i, cx| i.set_text(&name, cx));
                self.header.update(cx, |i, cx| i.set_text(&header, cx));
            }
            None => {
                self.draft = Value::Null;
                self.refs = [None, None];
                self.name.update(cx, |i, cx| i.set_text("", cx));
                self.header.update(cx, |i, cx| i.set_text("", cx));
            }
        }
        cx.notify();
    }

    fn selected_id(&self) -> Option<String> {
        self.selected
            .and_then(|i| self.entries.get(i))
            .map(entry_id)
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let entry = new_entry(&fresh_id(), &t("tpl.newName"));
        match add_entry(&self.entries, entry) {
            Ok(list) => {
                self.entries = list;
                self.persist(cx);
                let last = self.entries.len() - 1;
                self.select(Some(last), cx);
                self.say(t("tpl.unsavedNew"), false, cx);
            }
            Err(e) => self.say(list_message(&e), true, cx),
        }
    }

    fn duplicate(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        match duplicate_entry(&self.entries, &id, &fresh_id(), &t("tpl.copySuffix")) {
            Ok(list) => {
                self.entries = list;
                self.persist(cx);
                let last = self.entries.len() - 1;
                self.select(Some(last), cx);
                self.say(t("tpl.saved"), false, cx);
            }
            Err(e) => self.say(list_message(&e), true, cx),
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        // Xóa mẫu đang là mặc định phải hỏi trước (R6.11 tiêu chí 2).
        if id == self.default_id && !self.confirm_delete {
            self.confirm_delete = true;
            self.say(t("tpl.confirmDeleteDefault"), true, cx);
            return;
        }
        self.entries = remove_entry(&self.entries, &id);
        if id == self.default_id {
            self.default_id.clear();
        }
        self.persist(cx);
        self.select(None, cx);
        self.say(t("tpl.deleted"), false, cx);
    }

    fn make_default(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else {
            return;
        };
        self.default_id = if self.default_id == id {
            String::new()
        } else {
            id
        };
        self.persist(cx);
        let key = if self.default_id.is_empty() {
            "tpl.defaultCleared"
        } else {
            "tpl.defaultSet"
        };
        self.say(t(key), false, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let (name, header) = (
            self.name.read(cx).text().to_string(),
            self.header.read(cx).text().to_string(),
        );
        let mut saved = save_draft(&self.entries[index], &self.draft, &name, &header);
        for (k, (slot, ..)) in SLOTS.iter().enumerate() {
            saved = with_library_ref(&saved, *slot, self.refs[k].as_deref());
        }
        self.entries = replace_entry(&self.entries, &saved);
        self.persist(cx);
        self.select(Some(index), cx);
        self.say(t("tpl.saved"), false, cx);
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let Some(path) = crate::dialogs::save_json(
            self.ctx.initial_dir.as_deref(),
            &format!("{}.chef-template.json", entry_name(&self.entries[index])),
        ) else {
            return;
        };
        let text = template_file_text(&entry_template(&self.entries[index]));
        match std::fs::write(&path, text) {
            Ok(()) => self.say(t("tpl.exported"), false, cx),
            Err(e) => self.say(
                t_with("tpl.importFailed", &[("message", &e.to_string())]),
                true,
                cx,
            ),
        }
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let Some(path) = crate::dialogs::open_json(self.ctx.initial_dir.as_deref()) else {
            return;
        };
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| parse_template_file(&text).map_err(|e| format!("{e:?}")));
        match parsed {
            Ok(n) => {
                let name = n.template["name"].as_str().unwrap_or("").to_string();
                let mut entry = new_entry(&fresh_id(), &name);
                entry["template"] = n.template;
                match add_entry(&self.entries, entry) {
                    Ok(list) => {
                        self.entries = list;
                        self.persist(cx);
                        let last = self.entries.len() - 1;
                        self.select(Some(last), cx);
                        self.say(t("tpl.imported"), false, cx);
                    }
                    Err(e) => self.say(list_message(&e), true, cx),
                }
            }
            Err(message) => self.say(
                t_with("tpl.importFailed", &[("message", &message)]),
                true,
                cx,
            ),
        }
    }

    fn edit(&mut self, f: impl FnOnce(&Value) -> Value, cx: &mut Context<Self>) {
        if self.selected.is_some() {
            self.draft = f(&self.draft);
            cx.notify();
        }
    }

    /// Khung xem trước gần đúng bằng cùng công thức xếp chữ (`layout_box`) với dữ liệu mẫu.
    fn preview(&self, dark: bool) -> gpui::AnyElement {
        let t0 = &self.draft;
        let rows = render_rows(t0, &sample_values());
        let cols = preview_columns(t0, self.refs[1].is_some());
        let laid = layout_box(cols.text_w, BOX_H, t0, &rows);
        let border = t0
            .pointer("/border/color")
            .and_then(Value::as_str)
            .and_then(parse_hex);
        let text_color = t0
            .get("textColor")
            .and_then(Value::as_str)
            .and_then(parse_hex)
            .unwrap_or(if dark { 0xE6E8EBFF } else { 0x000000FF });
        let bold = t0.get("bold").and_then(Value::as_bool) == Some(true);
        let mut frame = div()
            .relative()
            .w(px((BOX_W * ZOOM) as f32))
            .h(px((BOX_H * ZOOM) as f32))
            .bg(rgba(
                BACKGROUNDS
                    .get(background_index(t0))
                    .filter(|(_, opacity, _)| *opacity > 0.0)
                    .and_then(|(c, ..)| parse_hex(c))
                    .unwrap_or(if dark { 0x1E2229FF } else { 0xFFFFFFFF }),
            ))
            .border_1()
            .border_color(rgba(border.unwrap_or(0x00000000)));
        if let Some((x, y, size)) = cols.check {
            let check = t0
                .get("checkColor")
                .and_then(Value::as_str)
                .and_then(parse_hex)
                .unwrap_or(0x1E8E3EFF);
            frame = frame.child(
                div()
                    .id("tpl-preview-check")
                    .absolute()
                    .left(px((x * ZOOM) as f32))
                    .top(px((y * ZOOM) as f32))
                    .size(px((size * ZOOM) as f32))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((size * ZOOM * 0.9) as f32))
                    .text_color(rgba(check))
                    .child("✓"),
            );
        }
        if let Some((x, y, w, h)) = cols.logo {
            frame = frame.child(
                div()
                    .id("tpl-preview-logo")
                    .absolute()
                    .left(px((x * ZOOM) as f32))
                    .top(px((y * ZOOM) as f32))
                    .w(px((w * ZOOM) as f32))
                    .h(px((h * ZOOM) as f32))
                    .border_1()
                    .border_dashed()
                    .border_color(rgba(if dark { 0x8A9099FF } else { 0x9AA0A6FF }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgba(if dark { 0x8A9099FF } else { 0x6B7280FF }))
                    .child(t("tpl.logoLabel")),
            );
        }
        for row in &laid.rows {
            frame = frame.child(
                div()
                    .absolute()
                    .left(px(((row.x + cols.text_x) * ZOOM) as f32))
                    .top(px(((row.y - row.font_size * 0.8) * ZOOM) as f32))
                    .text_size(px((row.font_size * ZOOM) as f32))
                    .line_height(px((row.font_size * ZOOM) as f32))
                    .text_color(rgba(text_color))
                    .when(bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                    .child(row.text.clone()),
            );
        }
        frame.into_any_element()
    }
}

impl Render for TemplateStudio {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;
        let mut order: Vec<FocusHandle> = Vec::new();
        let mut main = div().flex().flex_col().w_full().gap(px(10.));

        let heading = |text: String| {
            div()
                .text_size(px(chef_theme::shared::TEXT_MD))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(text)
        };

        // Danh sách mẫu.
        main = main.child(heading(t("tpl.listLabel")));
        if self.entries.is_empty() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("tpl.none")),
            );
        }
        for (i, entry) in self.entries.iter().enumerate() {
            let row_e = entity.clone();
            let mut label = entry_name(entry);
            if entry_id(entry) == self.default_id {
                label = format!("{label} · {}", t("tpl.defaultBadge"));
            }
            let mut b = Button::new(("tpl-row", i as u32), self.row_focus[i].clone())
                .label(label)
                .size(Size::Sm)
                .dark(dark)
                .on_click(move |_, _, cx| row_e.update(cx, |me, cx| me.select(Some(i), cx)));
            if self.selected == Some(i) {
                b = b.variant(Variant::Primary);
            }
            main = main.child(div().flex().child(b));
            order.push(self.row_focus[i].clone());
        }
        let (new_e, import_e) = (entity.clone(), entity.clone());
        let has_sel = self.selected.is_some();
        let (dup_e, del_e, def_e, exp_e) = (
            entity.clone(),
            entity.clone(),
            entity.clone(),
            entity.clone(),
        );
        let is_default = self.selected_id().is_some_and(|id| id == self.default_id);
        main = main.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    Button::new("tpl-new", self.new_focus.clone())
                        .label(t("tpl.new"))
                        .variant(Variant::Primary)
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| new_e.update(cx, |me, cx| me.create(cx))),
                )
                .child(
                    Button::new("tpl-dup", self.dup_focus.clone())
                        .label(t("tpl.duplicate"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(!has_sel)
                        .on_click(move |_, _, cx| dup_e.update(cx, |me, cx| me.duplicate(cx))),
                )
                .child(
                    Button::new("tpl-default", self.default_focus.clone())
                        .label(t(if is_default {
                            "tpl.unsetDefault"
                        } else {
                            "tpl.setDefault"
                        }))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(!has_sel)
                        .on_click(move |_, _, cx| def_e.update(cx, |me, cx| me.make_default(cx))),
                )
                .child(
                    Button::new("tpl-del", self.del_focus.clone())
                        .label(t("tpl.delete"))
                        .variant(Variant::Danger)
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(!has_sel)
                        .on_click(move |_, _, cx| del_e.update(cx, |me, cx| me.delete(cx))),
                )
                .child(
                    Button::new("tpl-import", self.import_focus.clone())
                        .label(t("tpl.import"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| import_e.update(cx, |me, cx| me.import(cx))),
                )
                .child(
                    Button::new("tpl-export", self.export_focus.clone())
                        .label(t("tpl.export"))
                        .size(Size::Sm)
                        .dark(dark)
                        .disabled(!has_sel)
                        .on_click(move |_, _, cx| exp_e.update(cx, |me, cx| me.export(cx))),
                ),
        );
        order.extend([
            self.new_focus.clone(),
            self.dup_focus.clone(),
            self.default_focus.clone(),
            self.del_focus.clone(),
            self.import_focus.clone(),
            self.export_focus.clone(),
        ]);

        if has_sel {
            let d = self.draft.clone();
            // Tên và tiêu đề.
            main = main
                .child(TextField::new("tpl-name", t("tpl.name"), self.name.clone()).dark(dark))
                .child(
                    TextField::new("tpl-header", t("tpl.header"), self.header.clone()).dark(dark),
                );
            order.push(self.name.read(cx).focus_handle(cx));
            order.push(self.header.read(cx).focus_handle(cx));

            // Bố cục ảnh.
            let layout_e = entity.clone();
            let items: Vec<ToggleItem> = LAYOUTS
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    ToggleItem::new(
                        ("tpl-layout", i as u32),
                        self.layout_focus[i].clone(),
                        t(&format!("tpl.layouts.{l}")),
                    )
                })
                .collect();
            main = main.child(
                ToggleGroup::new("tpl-layout", t("tpl.layout"), items)
                    .selected(index_of(&LAYOUTS, d.get("layout").and_then(Value::as_str)))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        layout_e.update(cx, |me, cx| {
                            me.edit(
                                |t| {
                                    let mut n = t.clone();
                                    n["layout"] = LAYOUTS[i].into();
                                    n
                                },
                                cx,
                            )
                        })
                    }),
            );
            order.extend(self.layout_focus.iter().cloned());

            // Dòng thông tin nào hiện.
            main = main.child(heading(t("tpl.lines")));
            let mut lines = div().flex().flex_wrap().gap(px(14.));
            for (i, source) in STUDIO_SOURCES.iter().enumerate() {
                let line_e = entity.clone();
                let source = *source;
                lines = lines.child(
                    Checkbox::new(
                        ("tpl-line", i as u32),
                        self.line_focus[i].clone(),
                        t(&format!("tpl.sources.{source}")),
                        if line_enabled(&d, source) {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        },
                    )
                    .dark(dark)
                    .on_change(move |state, _, cx| {
                        let on = *state == CheckState::Checked;
                        line_e.update(cx, |me, cx| me.edit(|t| set_line(t, source, on), cx));
                    }),
                );
            }
            main = main.child(lines);
            order.extend(self.line_focus.iter().cloned());

            // Ngày giờ.
            let date_e = entity.clone();
            let date_items: Vec<ToggleItem> = DATE_FORMATS
                .iter()
                .enumerate()
                .map(|(i, (_, key))| {
                    ToggleItem::new(("tpl-date", i as u32), self.date_focus[i].clone(), t(key))
                })
                .collect();
            main = main.child(
                ToggleGroup::new("tpl-date", t("tpl.dateFormat"), date_items)
                    .selected(date_index(&d))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        date_e.update(cx, |me, cx| {
                            me.edit(
                                |t| {
                                    let mut n = t.clone();
                                    n["dateFormat"] = DATE_FORMATS[i].0.into();
                                    n
                                },
                                cx,
                            )
                        })
                    }),
            );
            order.extend(self.date_focus.iter().cloned());

            // Cỡ chữ và căn ngang.
            let size_e = entity.clone();
            let size_items: Vec<ToggleItem> = FONT_SIZES
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    ToggleItem::new(
                        ("tpl-size", i as u32),
                        self.size_focus[i].clone(),
                        format!("{s}"),
                    )
                })
                .collect();
            main = main.child(
                ToggleGroup::new("tpl-size", t("tpl.fontSize"), size_items)
                    .selected(size_index(&d))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        size_e.update(cx, |me, cx| me.edit(|t| set_size(t, i), cx))
                    }),
            );
            order.extend(self.size_focus.iter().cloned());
            let align_e = entity.clone();
            let align_items: Vec<ToggleItem> = ALIGNS
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    ToggleItem::new(
                        ("tpl-align", i as u32),
                        self.align_focus[i].clone(),
                        t(&format!("tpl.aligns.{a}")),
                    )
                })
                .collect();
            main = main.child(
                ToggleGroup::new("tpl-align", t("tpl.align"), align_items)
                    .selected(index_of(&ALIGNS, d.get("align").and_then(Value::as_str)))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        align_e.update(cx, |me, cx| {
                            me.edit(
                                |t| {
                                    let mut n = t.clone();
                                    n["align"] = ALIGNS[i].into();
                                    n
                                },
                                cx,
                            )
                        })
                    }),
            );
            order.extend(self.align_focus.iter().cloned());

            // Các tùy chọn bật tắt.
            let flags: [(&str, &str); 4] = [
                ("showTimezone", "tpl.showTimezone"),
                ("bold", "tpl.bold"),
                ("checkmark", "tpl.checkmark"),
                ("border", "tpl.border"),
            ];
            let mut flag_row = div().flex().flex_wrap().gap(px(14.));
            for (i, (key, label)) in flags.iter().enumerate() {
                let on = if *key == "border" {
                    !d.get("border").is_none_or(Value::is_null)
                } else {
                    d.get(*key).and_then(Value::as_bool) == Some(true)
                };
                let flag_e = entity.clone();
                let key = *key;
                flag_row = flag_row.child(
                    Checkbox::new(
                        ("tpl-flag", i as u32),
                        self.flag_focus[i].clone(),
                        t(label),
                        if on {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        },
                    )
                    .dark(dark)
                    .on_change(move |state, _, cx| {
                        let on = *state == CheckState::Checked;
                        flag_e.update(cx, |me, cx| {
                            me.edit(
                                |t| {
                                    let mut n = t.clone();
                                    if key == "border" {
                                        n["border"] = if on {
                                            serde_json::json!({"color": "#1F3A93", "width": 0.8})
                                        } else {
                                            Value::Null
                                        };
                                    } else {
                                        n[key] = on.into();
                                    }
                                    n
                                },
                                cx,
                            )
                        });
                    }),
                );
            }
            main = main.child(flag_row);
            order.extend(self.flag_focus.iter().cloned());

            // Màu chữ, màu viền và màu dấu ✓ (chỉ hiện khi bật dấu ✓).
            let check_on = d.get("checkmark").and_then(Value::as_bool) == Some(true);
            let mut groups = vec![
                (
                    "tpl-tcolor",
                    "tpl.textColor",
                    &self.tcolor_focus,
                    color_index(d.get("textColor").and_then(Value::as_str)),
                    set_text_color as fn(&Value, usize) -> Value,
                ),
                (
                    "tpl-bcolor",
                    "tpl.borderColor",
                    &self.bcolor_focus,
                    color_index(d.pointer("/border/color").and_then(Value::as_str)),
                    set_border_color,
                ),
            ];
            if check_on {
                groups.push((
                    "tpl-ccolor",
                    "tpl.checkColor",
                    &self.ccolor_focus,
                    color_index(d.get("checkColor").and_then(Value::as_str)),
                    set_check_color,
                ));
            }
            for (name, label, focus, current, apply) in groups {
                let color_e = entity.clone();
                let items: Vec<ToggleItem> = COLOR_CHOICES
                    .iter()
                    .enumerate()
                    .map(|(i, (_, key))| {
                        ToggleItem::new((name, i as u32), focus[i].clone(), t(key))
                    })
                    .collect();
                main = main.child(
                    ToggleGroup::new(name, t(label), items)
                        .selected(current)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            color_e.update(cx, |me, cx| me.edit(|t| apply(t, i), cx))
                        }),
                );
                order.extend(focus.iter().cloned());
            }

            // Nền khung.
            let bg_e = entity.clone();
            let bg_items: Vec<ToggleItem> = BACKGROUNDS
                .iter()
                .enumerate()
                .map(|(i, (.., key))| {
                    ToggleItem::new(("tpl-bg", i as u32), self.bg_focus[i].clone(), t(key))
                })
                .collect();
            main = main.child(
                ToggleGroup::new("tpl-bg", t("tpl.background"), bg_items)
                    .selected(background_index(&d))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        bg_e.update(cx, |me, cx| me.edit(|t| set_background(t, i), cx))
                    }),
            );
            order.extend(self.bg_focus.iter().cloned());

            // Ảnh chữ ký và logo lấy từ thư viện chữ ký. Lõi đặt ảnh theo bố cục, logo ở cột phải.
            for (k, (slot, name, label, empty)) in SLOTS.iter().enumerate() {
                let mut choices = slot_items(&self.library, *slot);
                // Mục đang chọn nằm ngoài số mục hiện sẵn thì vẫn hiện để không mất khi lưu.
                if let Some(id) = &self.refs[k]
                    && !choices.iter().any(|c| &c.id == id)
                    && let Some(item) = self.library.iter().find(|l| &l.id == id)
                {
                    choices.truncate(LIBRARY_CHOICES - 1);
                    choices.push(item.clone());
                }
                let focus = &self.slot_focus[k];
                let mut items = vec![ToggleItem::new(
                    (*name, 0u32),
                    focus[0].clone(),
                    t("tpl.noImage"),
                )];
                for (i, item) in choices.iter().enumerate() {
                    items.push(ToggleItem::new(
                        (*name, i as u32 + 1),
                        focus[i + 1].clone(),
                        item.name.clone(),
                    ));
                }
                let selected = self.refs[k]
                    .as_ref()
                    .and_then(|id| choices.iter().position(|c| &c.id == id))
                    .map_or(0, |i| i + 1);
                let ids: Vec<String> = choices.iter().map(|c| c.id.clone()).collect();
                let slot_e = entity.clone();
                let is_image = *slot == Slot::Image;
                main = main.child(
                    ToggleGroup::new(*name, t(label), items)
                        .selected(selected)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            let id = i.checked_sub(1).and_then(|n| ids.get(n).cloned());
                            slot_e.update(cx, |me, cx| {
                                if me.selected.is_none() {
                                    return;
                                }
                                // Chọn ảnh khi mẫu đang "chỉ chữ" thì đặt ảnh bên trái để ảnh hiện ra.
                                if is_image
                                    && id.is_some()
                                    && me.draft.get("layout").and_then(Value::as_str)
                                        == Some("text-only")
                                {
                                    me.draft["layout"] = "image-left".into();
                                }
                                me.refs[k] = id;
                                cx.notify();
                            })
                        }),
                );
                order.extend(focus.iter().take(choices.len() + 1).cloned());
                if choices.is_empty() {
                    main = main.child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(t(empty)),
                    );
                }
            }

            // Xem trước gần đúng.
            main = main
                .child(heading(t("tpl.preview.label")))
                .child(self.preview(dark))
                .child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("tpl.previewNote")),
                );
        }

        if let Some(message) = self.message.clone() {
            main = main.child(
                div()
                    .id("tpl-message")
                    .text_size(px(small))
                    .text_color(rgba(if self.error {
                        colors.danger
                    } else {
                        colors.muted
                    }))
                    .child(message),
            );
        }

        let dialog = TaskDialog::new("tpl-dialog", t("tpl.title"), dark)
            .icon("icons/file-signature.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t("tpl.description"))
            .child(main)
            .run_label(t("tpl.save"))
            .can_run(has_sel)
            .tab_order(order);
        wire(dialog, self, cx, Self::save)
    }
}

/// Mở hộp thoại. Chỉ `Custom::SignTemplates` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::SignTemplates {
        return None;
    }
    custom_dialogs::mount(window, cx, |cx| TemplateStudio::new(ctx, return_to, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours_parse_with_full_alpha() {
        assert_eq!(parse_hex("#1F3A93"), Some(0x1F3A93FF));
        assert_eq!(parse_hex("1F3A93"), None);
        assert_eq!(parse_hex("#12"), None);
    }

    #[test]
    fn preview_columns_follow_the_core_layout() {
        let plain = serde_json::json!({"padding": 4.0, "border": null});
        let c = preview_columns(&plain, false);
        assert_eq!(
            (c.text_x, c.text_w),
            (0.0, BOX_W),
            "không ✓, không logo: cả khung"
        );
        assert!(c.check.is_none() && c.logo.is_none());

        let full = serde_json::json!({"padding": 4.0, "border": {"width": 1.0}, "checkmark": true});
        let c = preview_columns(&full, true);
        let (inset, ch) = (5.0, BOX_H - 10.0);
        let (lx, ly, lw, lh) = c.logo.unwrap();
        assert_eq!((ly, lh), (inset, ch));
        assert!((lx + lw - (BOX_W - inset)).abs() < 1e-9, "logo sát lề phải");
        let (kx, _, ks) = c.check.unwrap();
        assert_eq!(kx, inset);
        assert_eq!(ks, CHECK_MAX.min(ch * 0.7));
        // Vùng chữ (trừ lề padding mà layout_box tự thêm) nằm giữa dấu ✓ và logo.
        let (area_x, area_w) = (c.text_x + 4.0, c.text_w - 8.0);
        assert!((area_x - (inset + ks + GAP)).abs() < 1e-9);
        assert!((area_x + area_w - (lx - GAP)).abs() < 1e-9);
    }

    #[test]
    fn date_and_index_helpers_fall_back_to_the_first_choice() {
        assert_eq!(date_index(&serde_json::json!({})), 0);
        assert_eq!(
            date_index(&serde_json::json!({"dateFormat": "dd/MM/yyyy"})),
            1
        );
        assert_eq!(index_of(&LAYOUTS, Some("image-right")), 2);
        assert_eq!(index_of(&LAYOUTS, Some("nope")), 0);
        assert_eq!(index_of(&ALIGNS, None), 0);
    }

    #[test]
    fn every_studio_key_exists_in_both_languages() {
        let keys = [
            "tpl.title",
            "tpl.description",
            "tpl.listLabel",
            "tpl.new",
            "tpl.newName",
            "tpl.duplicate",
            "tpl.delete",
            "tpl.none",
            "tpl.unsavedNew",
            "tpl.save",
            "tpl.saved",
            "tpl.full",
            "tpl.saveFailed",
            "tpl.import",
            "tpl.export",
            "tpl.imported",
            "tpl.importFailed",
            "tpl.exported",
            "tpl.name",
            "tpl.header",
            "tpl.layout",
            "tpl.lines",
            "tpl.dateFormat",
            "tpl.showTimezone",
            "tpl.fontSize",
            "tpl.align",
            "tpl.bold",
            "tpl.checkmark",
            "tpl.border",
            "tpl.previewNote",
            "tpl.preview.label",
            "tpl.copySuffix",
            "tpl.deleted",
            "tpl.setDefault",
            "tpl.unsetDefault",
            "tpl.defaultSet",
            "tpl.defaultCleared",
            "tpl.defaultBadge",
            "tpl.confirmDeleteDefault",
            "tpl.textColor",
            "tpl.borderColor",
            "tpl.checkColor",
            "tpl.logo",
            "tpl.image",
            "tpl.noImage",
            "tpl.logoEmpty",
            "tpl.imageEmpty",
            "tpl.logoLabel",
            "tpl.background",
            "signDoc.logoLocked",
            "signDoc.logoMissing",
            "signDoc.logoOf",
        ];
        let mut all: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
        for l in LAYOUTS {
            all.push(format!("tpl.layouts.{l}"));
        }
        for a in ALIGNS {
            all.push(format!("tpl.aligns.{a}"));
        }
        for s in STUDIO_SOURCES {
            all.push(format!("tpl.sources.{s}"));
        }
        for (_, key) in COLOR_CHOICES {
            all.push(key.to_string());
        }
        for (.., key) in BACKGROUNDS {
            all.push(key.to_string());
        }
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in &all {
                assert!(catalog.contains_key(key.as_str()), "{lang:?}: thiếu {key}");
            }
        }
    }
}
