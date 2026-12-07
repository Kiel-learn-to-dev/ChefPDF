//! Hộp thoại viết tay của nhóm đặt đối tượng lên trang (TASKS_RUST R5.29–R5.38; FEATURES F). Bản GPUI
//! của `apps/ui/src/features/overlay/*Dialog.tsx`. Logic thuần ở `overlay_model.rs`, `overlay_common.rs`
//! và `overlay_prefs.rs`; module này chỉ giữ trạng thái form và vẽ.
//!
//! Đã có: **Watermark** (R5.29, F1): chữ hoặc ảnh, một dấu giữa trang hoặc lặp khắp trang, bốn mẫu có
//! sẵn và mẫu tự lưu (`overlayPresets`), tùy chọn dùng gần nhất (`prefs.overlay.watermark`), trang áp
//! dụng, xem trước dạng sơ đồ. Chạy `overlay.watermark` qua `ApplyRevision` nên có hoàn tác.
//!
//! Các loại khác (header/footer, số trang, Bates, QR, giấy tiêu đề) trả `None`: viewer rơi về hộp thoại
//! sinh từ schema như trước.
//!
//! Khác bản Electron: xem trước là khung trang trắng theo đúng tỉ lệ, chưa có ảnh trang và chưa xoay
//! dấu (GPUI không xoay chữ); tùy chọn dùng gần nhất được lưu lúc bấm Áp dụng, trước khi lõi chạy xong.

use chef_ui::button::{Button, Size, Variant};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, Switch, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::{TaskAdvanced, TaskDialog, TaskPreset, display_basename};
use chef_ui::text_input::TextInput;
use gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Render, SharedString, Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Map, Value};

use crate::custom_dialogs::{self, Custom};
use crate::overlay_common::{PagesChoice, PagesSel};
use crate::overlay_model::{
    PresetNameIssue, WatermarkForm, WatermarkLook, WatermarkMode, add_watermark_preset,
    builtin_watermarks, check_watermark, look_of, preset_look, read_watermark_presets,
    remove_watermark_preset, validate_preset_name, watermark_enums, watermark_form_from_json,
    watermark_form_json, watermark_params,
};
use crate::overlay_prefs::{read_prefs, write_prefs};
use crate::process::{
    Colors, ProcessContext, ProcessEvent, ProcessView, Runner, text_entity, wire,
};
use crate::viewer::Viewer;

/// Khóa settings.json của mẫu watermark tự lưu.
const PRESETS_KEY: &str = "overlayPresets";
/// Khóa settings.json của tùy chọn dùng gần nhất.
const PREFS_KEY: &str = "prefs";
/// Bề rộng khung xem trước (px logic).
const PREVIEW_WIDTH: f32 = 260.0;
/// Khổ A4 dọc (pt), khi không biết khổ trang.
const A4: (f32, f32) = (595.0, 842.0);

// ---------------------------------------------------------------------------
// Phần thuần
// ---------------------------------------------------------------------------

/// Số người dùng gõ: chấp nhận dấu phẩy thập phân. `None` khi trống hoặc không phải số hữu hạn.
pub fn parse_num(text: &str) -> Option<f64> {
    text.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

/// Số hiện trong ô nhập: bỏ phần thập phân thừa (`45`, `0.25`).
pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Màu `#RRGGBB` và độ mờ thành `0xRRGGBBAA` cho `gpui::rgba`. Màu sai về đen.
pub fn hex_rgba(hex: &str, opacity: f64) -> u32 {
    let rgb = hex
        .strip_prefix('#')
        .filter(|h| h.len() == 6)
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .unwrap_or(0);
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rgb << 8) | alpha
}

/// Tâm các dấu trên trang, theo tỉ lệ bề rộng và chiều cao (như bản xem trước Electron).
pub fn mark_cells(mode: WatermarkMode) -> Vec<(f32, f32)> {
    match mode {
        WatermarkMode::Center => vec![(0.5, 0.5)],
        WatermarkMode::Tiled => [0.2, 0.5, 0.8]
            .iter()
            .flat_map(|y| [0.2, 0.5, 0.8].iter().map(move |x| (*x, *y)))
            .collect(),
    }
}

/// Mục đang chọn trong ô mẫu của watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatermarkPreset {
    Custom,
    /// Chỉ số trong `builtin_watermarks()`.
    Builtin(usize),
    /// Chỉ số trong danh sách mẫu tự lưu.
    User(usize),
}

impl WatermarkPreset {
    /// Vị trí trong ô chọn: Tùy chỉnh, bốn mẫu có sẵn, rồi mẫu tự lưu.
    pub fn index(self) -> usize {
        match self {
            WatermarkPreset::Custom => 0,
            WatermarkPreset::Builtin(i) => 1 + i,
            WatermarkPreset::User(i) => 1 + builtin_watermarks().len() + i,
        }
    }

    pub fn from_index(index: usize, user_count: usize) -> WatermarkPreset {
        let builtin = builtin_watermarks().len();
        match index {
            0 => WatermarkPreset::Custom,
            i if i <= builtin => WatermarkPreset::Builtin(i - 1),
            i if i - 1 - builtin < user_count => WatermarkPreset::User(i - 1 - builtin),
            _ => WatermarkPreset::Custom,
        }
    }
}

/// Mẫu còn đúng với form hay không: sửa một trường của mẫu thì ô chọn về "Tùy chỉnh", như bản
/// Electron. `builtin_text` là chữ in trên trang của mẫu có sẵn đang chọn (đã dịch).
pub fn preset_still_matches(
    preset: WatermarkPreset,
    form: &WatermarkForm,
    builtin_text: Option<&str>,
    user: &[(String, Value)],
) -> bool {
    match preset {
        WatermarkPreset::Custom => true,
        WatermarkPreset::Builtin(i) => {
            let look = &builtin_watermarks()[i].1;
            !form.image && Some(form.text.as_str()) == builtin_text && &form.look == look
        }
        WatermarkPreset::User(i) => user
            .get(i)
            .is_some_and(|(_, params)| preset_look(params, &form.look) == form.look),
    }
}

fn preset_issue_key(issue: PresetNameIssue) -> &'static str {
    match issue {
        PresetNameIssue::Empty => "overlay.presetIssue.empty",
        PresetNameIssue::TooLong => "overlay.presetIssue.tooLong",
        PresetNameIssue::Duplicate => "overlay.presetIssue.duplicate",
    }
}

// ---------------------------------------------------------------------------
// Thành phần dùng chung
// ---------------------------------------------------------------------------

/// Ô "Trang áp dụng": ô chọn năm lựa chọn và ô khoảng trang khi chọn "Khoảng trang…".
struct PagesControl {
    choice: PagesChoice,
    range: Entity<TextInput>,
}

impl PagesControl {
    fn new<T: 'static>(sel: &PagesSel, cx: &mut Context<T>, subs: &mut Vec<Subscription>) -> Self {
        Self {
            choice: sel.choice,
            range: text_entity(cx, subs, &sel.range, t("range.hint")),
        }
    }

    fn sel(&self, cx: &App) -> PagesSel {
        PagesSel {
            choice: self.choice,
            range: self.range.read(cx).text().to_string(),
        }
    }

    /// `on_change` nhận lựa chọn mới. `invalid`: khoảng trang sai (viền và dòng lỗi).
    #[allow(clippy::too_many_arguments)]
    fn render(
        &self,
        id: &'static str,
        current: usize,
        page_count: usize,
        invalid: bool,
        dark: bool,
        on_change: impl Fn(PagesChoice, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let colors = Colors::of(dark);
        let options: Vec<SharedString> = PagesChoice::ALL
            .iter()
            .map(|c| {
                SharedString::from(match c {
                    PagesChoice::Current => t_with(
                        "overlay.pages.current",
                        &[("page", &(current + 1).to_string())],
                    ),
                    PagesChoice::All => {
                        t_with("overlay.pages.all", &[("count", &page_count.to_string())])
                    }
                    other => t(&format!("overlay.pages.{}", other.as_str())),
                })
            })
            .collect();
        let selected = PagesChoice::ALL
            .iter()
            .position(|c| *c == self.choice)
            .unwrap_or(0);
        let mut row = div().flex().items_center().gap(px(8.)).child(
            Select::new(id, t("overlay.pages.label"), options)
                .selected(selected)
                .width(200.0)
                .dark(dark)
                .on_change(move |index, window, cx| {
                    if let Some(choice) = PagesChoice::ALL.get(index).copied() {
                        on_change(choice, window, cx);
                    }
                }),
        );
        if self.choice == PagesChoice::Range {
            row = row.child(
                div().flex_1().child(
                    TextField::new(
                        SharedString::from(format!("{id}-range")),
                        t("overlay.pages.rangeText"),
                        self.range.clone(),
                    )
                    .hide_label(true)
                    .dark(dark),
                ),
            );
        }
        let small = chef_theme::shared::TEXT_SM;
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label(t("overlay.pages.label"), dark))
            .child(row)
            .children((self.choice == PagesChoice::Range).then(|| {
                div()
                    .text_size(px(small))
                    .text_color(rgba(if invalid { colors.danger } else { colors.muted }))
                    .child(if invalid {
                        t("overlay.err.pages")
                    } else {
                        t("range.hint")
                    })
            }))
            .into_any_element()
    }
}

fn label(text: String, dark: bool) -> impl IntoElement {
    div()
        .text_size(px(chef_theme::shared::TEXT_MD))
        .text_color(rgba(Colors::of(dark).text))
        .child(text)
}

fn hint(text: String, dark: bool) -> impl IntoElement {
    div()
        .text_size(px(chef_theme::shared::TEXT_SM))
        .text_color(rgba(Colors::of(dark).muted))
        .child(text)
}

fn check_state(on: bool) -> CheckState {
    if on {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
}

fn focus_of(input: &Entity<TextInput>, cx: &App) -> FocusHandle {
    input.read(cx).focus_handle(cx)
}

/// Prefs của cả app (`settings.prefs`), rỗng khi chưa có.
fn app_prefs(ctx: &ProcessContext, cx: &App) -> Map<String, Value> {
    ctx.settings
        .as_ref()
        .and_then(|s| s.read(cx).value(PREFS_KEY).as_object().cloned())
        .unwrap_or_default()
}

/// Lưu tùy chọn dùng gần nhất của một hộp thoại (bỏ đường dẫn). Lỗi ghi bị bỏ qua như bản Electron.
fn save_prefs<T: 'static>(ctx: &ProcessContext, dialog: &str, value: &Value, cx: &mut Context<T>) {
    let Some(panel) = ctx.settings.clone() else {
        return;
    };
    let prefs = write_prefs(&app_prefs(ctx, cx), dialog, value);
    let _ = panel.update(cx, |p, cx| p.set_value(PREFS_KEY, Value::Object(prefs), cx));
}

// ---------------------------------------------------------------------------
// Watermark (R5.29, F1)
// ---------------------------------------------------------------------------

pub struct WatermarkDialog {
    ctx: ProcessContext,
    /// Trang đang xem, tính từ 0.
    current: usize,
    preset: WatermarkPreset,
    user_presets: Vec<(String, Value)>,
    saving: bool,
    preset_name: Entity<TextInput>,
    preset_issue: Option<String>,
    save_toggle_focus: FocusHandle,
    save_focus: FocusHandle,
    delete_focus: FocusHandle,
    image: bool,
    kind_focus: [FocusHandle; 2],
    text: Entity<TextInput>,
    font_size: Entity<TextInput>,
    color: Entity<TextInput>,
    path: String,
    choose_focus: FocusHandle,
    mode: WatermarkMode,
    mode_focus: [FocusHandle; 2],
    pages: PagesControl,
    /// Bề rộng và cao của ảnh: không có ô trên form (như bản Electron), giữ từ prefs.
    size: (f64, f64),
    advanced_open: bool,
    rotation: Entity<TextInput>,
    opacity: Entity<TextInput>,
    spacing: Entity<TextInput>,
    bold: bool,
    bold_focus: FocusHandle,
    under: bool,
    under_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for WatermarkDialog {}

impl ProcessView for WatermarkDialog {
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

impl WatermarkDialog {
    fn new(ctx: ProcessContext, return_to: FocusHandle, cx: &mut Context<Self>) -> Self {
        let defaults = watermark_form_json(&WatermarkForm::default());
        let stored = read_prefs(
            &app_prefs(&ctx, cx),
            "watermark",
            &defaults,
            &watermark_enums(),
        );
        let form = watermark_form_from_json(&stored);
        let user_presets = ctx
            .settings
            .as_ref()
            .map(|s| read_watermark_presets(&s.read(cx).value(PRESETS_KEY)))
            .unwrap_or_default();
        let current = ctx.target_pages.first().copied().unwrap_or(0);
        let mut subs = Vec::new();
        let num = |v: f64| fmt_num(v);
        let text = text_entity(cx, &mut subs, &form.text, "");
        let font_size = text_entity(cx, &mut subs, &num(form.look.font_size), "");
        let color = text_entity(cx, &mut subs, &form.look.color, "#808080");
        let rotation = text_entity(cx, &mut subs, &num(form.look.rotation), "");
        let opacity = text_entity(cx, &mut subs, &num(form.look.opacity), "");
        let spacing = text_entity(cx, &mut subs, &num(form.spacing), "");
        let preset_name = text_entity(cx, &mut subs, "", t("overlay.wm.presetName"));
        let pages = PagesControl::new(&form.pages, cx, &mut subs);
        Self {
            ctx,
            current,
            preset: WatermarkPreset::Custom,
            user_presets,
            saving: false,
            preset_name,
            preset_issue: None,
            save_toggle_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            delete_focus: cx.focus_handle(),
            image: form.image,
            kind_focus: [cx.focus_handle(), cx.focus_handle()],
            text,
            font_size,
            color,
            path: form.path,
            choose_focus: cx.focus_handle(),
            mode: form.mode,
            mode_focus: [cx.focus_handle(), cx.focus_handle()],
            pages,
            size: (form.width, form.height),
            advanced_open: false,
            rotation,
            opacity,
            spacing,
            bold: form.look.bold,
            bold_focus: cx.focus_handle(),
            under: form.under,
            under_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: subs,
        }
    }

    /// Form hiện tại. Ô số gõ sai thành NaN để `check_watermark` báo đúng trường.
    fn form(&self, cx: &App) -> WatermarkForm {
        let num = |input: &Entity<TextInput>| parse_num(input.read(cx).text()).unwrap_or(f64::NAN);
        WatermarkForm {
            image: self.image,
            text: self.text.read(cx).text().to_string(),
            path: self.path.clone(),
            look: WatermarkLook {
                font_size: num(&self.font_size),
                bold: self.bold,
                color: self.color.read(cx).text().trim().to_string(),
                opacity: num(&self.opacity),
                rotation: num(&self.rotation),
            },
            mode: self.mode,
            spacing: num(&self.spacing),
            width: self.size.0,
            height: self.size.1,
            under: self.under,
            pages: self.pages.sel(cx),
        }
    }

    fn set_look(&mut self, look: &WatermarkLook, cx: &mut Context<Self>) {
        self.font_size
            .update(cx, |i, cx| i.set_text(&fmt_num(look.font_size), cx));
        self.color.update(cx, |i, cx| i.set_text(&look.color, cx));
        self.opacity
            .update(cx, |i, cx| i.set_text(&fmt_num(look.opacity), cx));
        self.rotation
            .update(cx, |i, cx| i.set_text(&fmt_num(look.rotation), cx));
        self.bold = look.bold;
    }

    /// Mẫu đang chọn nếu form còn khớp mẫu, không thì "Tùy chỉnh".
    fn effective_preset(&self, cx: &App) -> WatermarkPreset {
        let builtin_text = match self.preset {
            WatermarkPreset::Builtin(i) => Some(t(builtin_watermarks()[i].2)),
            _ => None,
        };
        if preset_still_matches(
            self.preset,
            &self.form(cx),
            builtin_text.as_deref(),
            &self.user_presets,
        ) {
            self.preset
        } else {
            WatermarkPreset::Custom
        }
    }

    fn choose_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        self.preset = WatermarkPreset::from_index(index, self.user_presets.len());
        match self.preset {
            WatermarkPreset::Custom => {}
            WatermarkPreset::Builtin(i) => {
                let (_, look, text_key) = &builtin_watermarks()[i];
                self.image = false;
                let text = t(text_key);
                self.text.update(cx, |input, cx| input.set_text(&text, cx));
                self.set_look(look, cx);
            }
            WatermarkPreset::User(i) => {
                let look = preset_look(&self.user_presets[i].1, &look_of(&self.form(cx)));
                self.set_look(&look, cx);
            }
        }
        cx.notify();
    }

    fn write_presets(&mut self, raw: Value, cx: &mut Context<Self>) -> Result<(), String> {
        self.user_presets = read_watermark_presets(&raw);
        match self.ctx.settings.clone() {
            Some(panel) => panel.update(cx, |p, cx| p.set_value(PRESETS_KEY, raw, cx)),
            None => Ok(()),
        }
    }

    fn raw_presets(&self, cx: &App) -> Value {
        self.ctx
            .settings
            .as_ref()
            .map(|s| s.read(cx).value(PRESETS_KEY))
            .unwrap_or(Value::Array(Vec::new()))
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let raw_name = self.preset_name.read(cx).text().to_string();
        let mut taken: Vec<String> = builtin_watermarks().iter().map(|b| t(b.2)).collect();
        taken.extend(self.user_presets.iter().map(|(n, _)| n.clone()));
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        match validate_preset_name(&raw_name, &taken) {
            Err(issue) => self.preset_issue = Some(t(preset_issue_key(issue))),
            Ok(name) => {
                let look = look_of(&self.form(cx));
                let raw = add_watermark_preset(&self.raw_presets(cx), &name, &look);
                self.preset_issue = self.write_presets(raw, cx).err();
                if self.preset_issue.is_none() {
                    self.saving = false;
                    self.preset_name.update(cx, |i, cx| i.set_text("", cx));
                }
                self.preset = self
                    .user_presets
                    .iter()
                    .position(|(n, _)| *n == name)
                    .map_or(WatermarkPreset::Custom, WatermarkPreset::User);
            }
        }
        cx.notify();
    }

    fn delete_preset(&mut self, cx: &mut Context<Self>) {
        let WatermarkPreset::User(i) = self.effective_preset(cx) else {
            return;
        };
        let Some(name) = self.user_presets.get(i).map(|(n, _)| n.clone()) else {
            return;
        };
        let raw = remove_watermark_preset(&self.raw_presets(cx), &name);
        self.preset = WatermarkPreset::Custom;
        self.preset_issue = self.write_presets(raw, cx).err();
        cx.notify();
    }

    fn choose_image(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_image(self.ctx.initial_dir.as_deref()) {
            self.path = path.display().to_string();
            self.image = true;
        }
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.runner.running {
            return;
        }
        let form = self.form(cx);
        if check_watermark(&form, self.ctx.page_count, self.current).is_err() {
            return;
        }
        save_prefs(&self.ctx, "watermark", &watermark_form_json(&form), cx);
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "overlay.watermark",
            params: watermark_params(&form, self.current, self.ctx.page_count),
        });
    }

    /// Khung trang theo tỉ lệ thật với dấu ở giữa hoặc lặp 3×3 (gần đúng, chưa xoay).
    fn preview(&self, form: &WatermarkForm) -> impl IntoElement {
        let colors = Colors::of(self.ctx.dark);
        let (pw, ph) = self
            .ctx
            .page_sizes
            .get(self.current)
            .copied()
            .filter(|(w, h)| *w > 0.0 && *h > 0.0)
            .unwrap_or(A4);
        let scale = PREVIEW_WIDTH / pw;
        let (w, h) = (PREVIEW_WIDTH, ph * scale);
        let content = if form.image {
            display_basename(&form.path).to_string()
        } else {
            form.text.clone()
        };
        let font = if form.image {
            14.0
        } else {
            (form.look.font_size as f32 * scale).clamp(4.0, 200.0)
        };
        let color = if form.image {
            hex_rgba("#606060", form.look.opacity)
        } else {
            hex_rgba(&form.look.color, form.look.opacity)
        };
        let line = font * 1.4;
        let mut page = div()
            .relative()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .bg(rgba(0xffffffff))
            .border_1()
            .border_color(rgba(colors.border));
        for (x, y) in mark_cells(form.mode) {
            page = page.child(
                div()
                    .absolute()
                    .left(px(x * w - w))
                    .top(px(y * h - line / 2.0))
                    .w(px(2.0 * w))
                    .h(px(line))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(font))
                    .when(form.look.bold && !form.image, |d| {
                        d.font_weight(gpui::FontWeight::BOLD)
                    })
                    .text_color(rgba(color))
                    .whitespace_nowrap()
                    .child(content.clone()),
            );
        }
        div().flex().justify_center().child(page)
    }
}

impl Render for WatermarkDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let form = self.form(cx);
        let check = check_watermark(&form, self.ctx.page_count, self.current);
        let effective = self.effective_preset(cx);

        // Ô mẫu và hai nút lưu, xóa.
        let mut options: Vec<SharedString> = vec![t("overlay.wm.custom").into()];
        options.extend(
            builtin_watermarks()
                .iter()
                .map(|b| SharedString::from(format!("{}: {}", t("overlay.wm.builtin"), t(b.2)))),
        );
        options.extend(
            self.user_presets
                .iter()
                .map(|(n, _)| SharedString::from(n.clone())),
        );
        let on_preset = entity.clone();
        let on_toggle_save = entity.clone();
        let mut preset = TaskPreset::new(options, effective.index())
            .width(240.0)
            .on_change(move |index, _, cx| {
                on_preset.update(cx, |me, cx| me.choose_preset(index, cx));
            })
            .action(
                Button::new("ov-wm-save-toggle", self.save_toggle_focus.clone())
                    .icon("icons/save.svg")
                    .aria_label(t("overlay.wm.savePreset"))
                    .variant(Variant::Ghost)
                    .size(Size::Sm)
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        on_toggle_save.update(cx, |me, cx| {
                            me.saving = !me.saving;
                            me.preset_issue = None;
                            cx.notify();
                        });
                    }),
            );
        if matches!(effective, WatermarkPreset::User(_)) {
            let on_delete = entity.clone();
            preset = preset.action(
                Button::new("ov-wm-delete", self.delete_focus.clone())
                    .icon("icons/trash-2.svg")
                    .aria_label(t("overlay.wm.deletePreset"))
                    .variant(Variant::Ghost)
                    .size(Size::Sm)
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        on_delete.update(cx, |me, cx| me.delete_preset(cx));
                    }),
            );
        }

        let mut main = div().flex().flex_col().w_full().gap(px(12.));
        if self.saving {
            let on_save = entity.clone();
            main = main.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(
                                div().flex_1().child(
                                    TextField::new(
                                        "ov-wm-preset-name",
                                        t("overlay.wm.presetName"),
                                        self.preset_name.clone(),
                                    )
                                    .dark(dark),
                                ),
                            )
                            .child(
                                Button::new("ov-wm-save", self.save_focus.clone())
                                    .label(t("overlay.wm.savePresetConfirm"))
                                    .variant(Variant::Primary)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        on_save.update(cx, |me, cx| me.save_preset(cx));
                                    }),
                            ),
                    )
                    .children(self.preset_issue.clone().map(|text| {
                        div()
                            .text_size(px(chef_theme::shared::TEXT_SM))
                            .text_color(rgba(colors.danger))
                            .child(text)
                    })),
            );
        }

        // Loại: chữ hoặc ảnh.
        let on_kind = entity.clone();
        main = main.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(t("overlay.wm.kind"), dark))
                .child(
                    chef_ui::choice::ToggleGroup::new(
                        "ov-wm-kind",
                        t("overlay.wm.kind"),
                        vec![
                            chef_ui::choice::ToggleItem::new(
                                ("ov-wm-kind", 0u32),
                                self.kind_focus[0].clone(),
                                t("overlay.wm.kindText"),
                            ),
                            chef_ui::choice::ToggleItem::new(
                                ("ov-wm-kind", 1u32),
                                self.kind_focus[1].clone(),
                                t("overlay.wm.kindImage"),
                            ),
                        ],
                    )
                    .selected(usize::from(self.image))
                    .dark(dark)
                    .on_change(move |index, _, cx| {
                        on_kind.update(cx, |me, cx| {
                            me.image = index == 1;
                            cx.notify();
                        });
                    }),
                ),
        );

        if self.image {
            let on_choose = entity.clone();
            let shown = if self.path.is_empty() {
                t("overlay.image.noFile")
            } else {
                display_basename(&self.path).to_string()
            };
            main = main.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label(t("overlay.image.file"), dark))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(chef_theme::shared::TEXT_MD))
                                    .text_color(rgba(if self.path.is_empty() {
                                        colors.muted
                                    } else {
                                        colors.text
                                    }))
                                    .child(shown),
                            )
                            .child(
                                Button::new("ov-wm-choose", self.choose_focus.clone())
                                    .label(t("overlay.image.choose"))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        on_choose.update(cx, |me, cx| me.choose_image(cx));
                                    }),
                            ),
                    )
                    .child(hint(t("overlay.image.fileHint"), dark)),
            );
        } else {
            main = main
                .child(
                    TextField::new("ov-wm-text", t("overlay.wm.text"), self.text.clone())
                        .dark(dark),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(
                            div().flex_1().child(
                                TextField::new(
                                    "ov-wm-size",
                                    t("overlay.look.fontSize"),
                                    self.font_size.clone(),
                                )
                                .dark(dark),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .items_end()
                                .gap(px(6.))
                                .child(
                                    div().flex_1().child(
                                        TextField::new(
                                            "ov-wm-color",
                                            t("overlay.look.color"),
                                            self.color.clone(),
                                        )
                                        .dark(dark),
                                    ),
                                )
                                .child(
                                    div()
                                        .size(px(28.))
                                        .mb(px(2.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(rgba(colors.border))
                                        .bg(rgba(hex_rgba(&form.look.color, 1.0))),
                                ),
                        ),
                );
        }

        // Cách đặt.
        let on_mode = entity.clone();
        main = main.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(t("overlay.wm.layout"), dark))
                .child(
                    chef_ui::choice::ToggleGroup::new(
                        "ov-wm-mode",
                        t("overlay.wm.layout"),
                        vec![
                            chef_ui::choice::ToggleItem::new(
                                ("ov-wm-mode", 0u32),
                                self.mode_focus[0].clone(),
                                t("overlay.wm.center"),
                            ),
                            chef_ui::choice::ToggleItem::new(
                                ("ov-wm-mode", 1u32),
                                self.mode_focus[1].clone(),
                                t("overlay.wm.tiled"),
                            ),
                        ],
                    )
                    .selected(usize::from(self.mode == WatermarkMode::Tiled))
                    .dark(dark)
                    .on_change(move |index, _, cx| {
                        on_mode.update(cx, |me, cx| {
                            me.mode = if index == 1 {
                                WatermarkMode::Tiled
                            } else {
                                WatermarkMode::Center
                            };
                            cx.notify();
                        });
                    }),
                ),
        );

        // Trang áp dụng.
        let on_pages = entity.clone();
        main = main.child(self.pages.render(
            "ov-wm-pages",
            self.current,
            self.ctx.page_count,
            check == Err("pages"),
            dark,
            move |choice, _, cx| {
                on_pages.update(cx, |me, cx| {
                    me.pages.choice = choice;
                    cx.notify();
                });
            },
        ));

        // Nâng cao.
        let (on_adv, on_bold, on_under) = (entity.clone(), entity.clone(), entity.clone());
        let advanced = TaskAdvanced::new(self.advanced_open)
            .on_toggle(move |_, cx| {
                on_adv.update(cx, |me, cx| {
                    me.advanced_open = !me.advanced_open;
                    cx.notify();
                });
            })
            .child(
                TextField::new(
                    "ov-wm-rotation",
                    t("overlay.look.rotation"),
                    self.rotation.clone(),
                )
                .dark(dark),
            )
            .child(
                TextField::new(
                    "ov-wm-opacity",
                    t("overlay.look.opacity"),
                    self.opacity.clone(),
                )
                .dark(dark),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        TextField::new(
                            "ov-wm-spacing",
                            t("overlay.wm.spacing"),
                            self.spacing.clone(),
                        )
                        .dark(dark),
                    )
                    .child(hint(t("overlay.wm.spacingHint"), dark)),
            )
            .child(
                Checkbox::new(
                    "ov-wm-bold",
                    self.bold_focus.clone(),
                    t("overlay.look.bold"),
                    check_state(self.bold),
                )
                .dark(dark)
                .on_change(move |s, _, cx| {
                    let on = *s == CheckState::Checked;
                    on_bold.update(cx, |me, cx| {
                        me.bold = on;
                        cx.notify();
                    });
                }),
            )
            .child(
                Switch::new(
                    "ov-wm-under",
                    self.under_focus.clone(),
                    t("overlay.look.under"),
                    self.under,
                )
                .dark(dark)
                .on_change(move |on, _, cx| {
                    let on = *on;
                    on_under.update(cx, |me, cx| {
                        me.under = on;
                        cx.notify();
                    });
                }),
            );

        let warnings: Vec<String> = match check {
            Err(field) => vec![t(&format!("overlay.err.{field}"))],
            Ok(()) => Vec::new(),
        };

        let mut tab_order = vec![self.save_toggle_focus.clone()];
        if matches!(effective, WatermarkPreset::User(_)) {
            tab_order.push(self.delete_focus.clone());
        }
        if self.saving {
            tab_order.push(focus_of(&self.preset_name, cx));
            tab_order.push(self.save_focus.clone());
        }
        tab_order.extend(self.kind_focus.iter().cloned());
        if self.image {
            tab_order.push(self.choose_focus.clone());
        } else {
            for input in [&self.text, &self.font_size, &self.color] {
                tab_order.push(focus_of(input, cx));
            }
        }
        tab_order.extend(self.mode_focus.iter().cloned());
        tab_order.push(select::trigger_focus("ov-wm-pages", window, cx));
        if self.pages.choice == PagesChoice::Range {
            tab_order.push(focus_of(&self.pages.range, cx));
        }
        let advanced_order = vec![
            focus_of(&self.rotation, cx),
            focus_of(&self.opacity, cx),
            focus_of(&self.spacing, cx),
            self.bold_focus.clone(),
            self.under_focus.clone(),
        ];

        let dialog = TaskDialog::new("watermark-dialog", t("overlay.watermark.title"), dark)
            .icon("icons/droplets.svg")
            .description(t("overlay.watermark.description"))
            .size(Width::Xl)
            .side_width(400.0)
            .return_focus(self.return_to.clone())
            .preset(preset)
            .child(main)
            .advanced(advanced)
            .preview(self.preview(&form))
            .warnings(warnings)
            .run_label(t("overlay.apply"))
            .can_run(check.is_ok() && !self.runner.running)
            .tab_order(tab_order)
            .advanced_tab_order(advanced_order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại đặt đối tượng. Loại chưa có bản viết tay trả `None` (dùng hộp thoại schema).
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    match kind {
        Custom::Watermark => {
            custom_dialogs::mount(window, cx, |cx| WatermarkDialog::new(ctx, return_to, cx))
        }
        _ => crate::header_footer::open(kind, ctx, return_to, window, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_parse_with_comma_and_print_without_trailing_zeros() {
        assert_eq!(parse_num(" 0,25 "), Some(0.25));
        assert_eq!(parse_num("45"), Some(45.0));
        assert_eq!(parse_num(""), None);
        assert_eq!(parse_num("abc"), None);
        assert_eq!(parse_num("inf"), None);
        assert_eq!(fmt_num(45.0), "45");
        assert_eq!(fmt_num(0.25), "0.25");
        assert_eq!(fmt_num(-12.5), "-12.5");
        assert_eq!(fmt_num(1.0 / 3.0), "0.333");
    }

    #[test]
    fn hex_colors_pack_with_opacity() {
        assert_eq!(hex_rgba("#B00020", 1.0), 0xB00020FF);
        assert_eq!(hex_rgba("#808080", 0.25), 0x80808040);
        assert_eq!(hex_rgba("red", 0.5), 0x00000080);
    }

    #[test]
    fn tiled_preview_has_nine_marks_and_center_one() {
        assert_eq!(mark_cells(WatermarkMode::Center), vec![(0.5, 0.5)]);
        let tiled = mark_cells(WatermarkMode::Tiled);
        assert_eq!(tiled.len(), 9);
        assert_eq!(tiled[0], (0.2, 0.2));
        assert_eq!(tiled[8], (0.8, 0.8));
    }

    #[test]
    fn preset_index_round_trips() {
        let builtin = builtin_watermarks().len();
        for p in [
            WatermarkPreset::Custom,
            WatermarkPreset::Builtin(0),
            WatermarkPreset::Builtin(builtin - 1),
            WatermarkPreset::User(0),
            WatermarkPreset::User(2),
        ] {
            assert_eq!(WatermarkPreset::from_index(p.index(), 3), p);
        }
        assert_eq!(
            WatermarkPreset::from_index(1 + builtin + 3, 3),
            WatermarkPreset::Custom,
            "chỉ số ngoài danh sách về Tùy chỉnh"
        );
    }

    #[test]
    fn editing_a_preset_field_falls_back_to_custom() {
        let (_, look, _) = builtin_watermarks()[1].clone();
        let mut form = WatermarkForm {
            text: "MẬT".into(),
            look: look.clone(),
            ..WatermarkForm::default()
        };
        let p = WatermarkPreset::Builtin(1);
        assert!(preset_still_matches(p, &form, Some("MẬT"), &[]));
        form.look.opacity = 0.5;
        assert!(!preset_still_matches(p, &form, Some("MẬT"), &[]));
        form.look = look.clone();
        form.text = "KHÁC".into();
        assert!(!preset_still_matches(p, &form, Some("MẬT"), &[]));

        let user = vec![(
            "Của tôi".to_string(),
            json!({"fontSize": 90, "bold": true, "color": "#B00020", "opacity": 0.2, "rotation": 45}),
        )];
        form.text = "bất kỳ".into();
        assert!(
            preset_still_matches(WatermarkPreset::User(0), &form, None, &user),
            "mẫu tự lưu chỉ giữ giao diện, không giữ chữ"
        );
        form.look.rotation = 0.0;
        assert!(!preset_still_matches(
            WatermarkPreset::User(0),
            &form,
            None,
            &user
        ));
        assert!(!preset_still_matches(
            WatermarkPreset::User(5),
            &form,
            None,
            &user
        ));
    }

    #[test]
    fn every_check_field_has_an_error_text() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for field in [
                "text", "fontSize", "color", "opacity", "rotation", "spacing", "pages", "path",
                "size",
            ] {
                let key = format!("overlay.err.{field}");
                assert!(catalog.contains_key(&key), "{lang:?}: thiếu {key}");
            }
            for p in builtin_watermarks() {
                assert!(catalog.contains_key(p.2), "{lang:?}: thiếu {}", p.2);
            }
        }
    }

    #[test]
    fn stored_prefs_drive_the_initial_form() {
        let mut prefs = Map::new();
        prefs.insert(
            "overlay".into(),
            json!({"watermark": {"kind": "image", "text": "X", "mode": "tiled", "spacing": 10,
                   "path": "C:/never.png", "pages": {"choice": "odd", "range": ""}}}),
        );
        let defaults = watermark_form_json(&WatermarkForm::default());
        let form = watermark_form_from_json(&read_prefs(
            &prefs,
            "watermark",
            &defaults,
            &watermark_enums(),
        ));
        assert!(form.image);
        assert_eq!(form.text, "X");
        assert_eq!(form.mode, WatermarkMode::Tiled);
        assert_eq!(form.spacing, 10.0);
        assert_eq!(form.path, "", "đường dẫn không bao giờ đọc từ prefs");
        assert_eq!(form.pages.choice, PagesChoice::Odd);
    }
}
