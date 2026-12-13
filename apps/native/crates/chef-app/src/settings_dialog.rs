//! Cài đặt của app và hộp thoại Cài đặt (TASKS_RUST R2.14, BLUEPRINT_RUST §7.1): giao diện, ngôn ngữ
//! và thư mục lưu mặc định, ghi vào settings.json như bản Electron.
//!
//! `SettingsPanel` là nơi duy nhất giữ và ghi settings.json trong một cửa sổ. Cửa sổ (`DocumentHost`)
//! tạo một thực thể và chia cho mọi tab, nên các tab luôn thấy cùng một giá trị và không ghi đè lẫn
//! nhau (kể cả danh sách file gần đây). Hộp thoại do cửa sổ vẽ, nên mở được cả ở màn hình Start.
//!
//! Điều khiển: nhóm nút chọn (giao diện, R2.05), ô chọn (ngôn ngữ, R2.08), ô nhập (thư mục). Thay đổi
//! có hiệu lực ngay và được ghi ngay. Phần chọn thư mục bằng hộp thoại của Windows chưa làm (R2.30).

use std::path::Path;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, SharedString, Subscription, Window,
    div, prelude::*, px, rgba,
};

use chef_ui::button::{Button, Variant};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::{Dialog, Width};
use chef_ui::form::TextField;
use chef_ui::i18n::{self, t};
use chef_ui::select::{self, Select};
use chef_ui::text_input::{TextInput, TextInputEvent};

use crate::settings::{self, Language, RecentFile, Settings, Theme};
use crate::theme;

const LANGUAGE_SELECT: &str = "settings-language";

/// Cài đặt đang dùng và trạng thái hộp thoại Cài đặt của một cửa sổ.
pub struct SettingsPanel {
    /// settings.json đã đọc. None khi file không đọc được: thay đổi chỉ còn trong phiên này.
    settings: Option<Settings>,
    read_error: Option<String>,
    /// Lỗi của lần ghi gần nhất, hiện trong hộp thoại.
    write_error: Option<String>,
    theme: Theme,
    language: Language,
    save_dir: Option<String>,
    open: bool,
    /// Ba nút chọn giao diện: hệ thống, sáng, tối.
    theme_handles: Vec<FocusHandle>,
    close_handle: FocusHandle,
    /// Hai nút của mục Giới thiệu: mở thư mục nhật ký và thư mục dữ liệu (R9.06).
    open_logs_handle: FocusHandle,
    open_data_handle: FocusHandle,
    /// Ba nút "Mở bằng" (R9.02): đăng ký, gỡ, mở cài đặt ứng dụng mặc định của Windows.
    assoc_handles: [FocusHandle; 3],
    /// Kiểm tra bản mới thủ công (R9.08): trạng thái và hai nút (kiểm tra, mở trang tải).
    update: UpdateUi,
    update_handles: [FocusHandle; 2],
    /// Lõi xử lý để đọc phiên bản (`system.ping`, R9.06); đặt bởi cửa sổ chính.
    core: Option<std::sync::Arc<std::sync::Mutex<chef_rpc::supervisor::Supervisor>>>,
    core_version: CoreVersion,
    /// Ghi chú di chuyển từ Electron (R9.09): có `secrets.json` thì phải nhập lại mật khẩu PFX.
    migration_note: Option<String>,
    /// Phần tử có tiêu điểm lúc mở hộp thoại; tiêu điểm trả về đó khi đóng.
    return_to: Option<FocusHandle>,
    dir_input: Entity<TextInput>,
    /// Tên người dùng cho biến {user} của con dấu (F2) và danh sách máy chủ TSA (I28), R9.01.
    user_input: Entity<TextInput>,
    tsa_input: Entity<TextInput>,
    tsa_message: Option<String>,
    /// Trần cache bitmap trang, MB (R9.01, R1.33): ô nhập, thông báo; đổi có hiệu lực ngay.
    cache_input: Entity<TextInput>,
    cache_message: Option<String>,
    _cache_subscription: Subscription,
    /// Thời gian lõi tự tắt khi rảnh, phút (R9.01, R3.03): có hiệu lực từ lần mở app sau.
    idle_input: Entity<TextInput>,
    idle_message: Option<String>,
    _idle_subscription: Subscription,
    _user_subscription: Subscription,
    _tsa_subscription: Subscription,
    _subscription: Subscription,
}

/// Trạng thái kiểm tra bản mới hiện trong mục Giới thiệu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateUi {
    Idle,
    Checking,
    /// Thông điệp đã dịch và, khi có bản mới, đường dẫn trang tải.
    Done {
        message: String,
        url: Option<String>,
    },
}

/// Chuyển kết quả kiểm tra thành thông điệp hiển thị.
fn update_ui_of(result: Result<crate::update_check::UpdateStatus, String>) -> UpdateUi {
    use crate::update_check::UpdateStatus;
    match result {
        Ok(UpdateStatus::UpToDate) => UpdateUi::Done {
            message: i18n::t_with("about.updateUpToDate", &[("version", app_version())]),
            url: None,
        },
        Ok(UpdateStatus::Newer { version, url }) => UpdateUi::Done {
            message: i18n::t_with("about.updateNewer", &[("version", &version)]),
            url: Some(url),
        },
        Ok(UpdateStatus::NoReleases) => UpdateUi::Done {
            message: t("about.updateNone"),
            url: None,
        },
        Err(message) => UpdateUi::Done {
            message: i18n::t_with("about.updateError", &[("message", &message)]),
            url: None,
        },
    }
}

/// Phiên bản lõi hiện trong mục Giới thiệu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreVersion {
    Unknown,
    Loading,
    Known { version: String, python: String },
    Failed,
}

/// Đọc kết quả `system.ping` (`{"version", "python"}`); thiếu trường thì `None`.
pub fn core_version_of(reply: &serde_json::Value) -> Option<CoreVersion> {
    let field = |k: &str| reply.get(k)?.as_str().map(str::to_string);
    Some(CoreVersion::Known {
        version: field("version")?,
        python: field("python")?,
    })
}

/// Gợi ý có khoảng giá trị `{{min}}`–`{{max}}` điền sẵn.
fn range_hint(key: &str, min: u32, max: u32) -> String {
    i18n::t_with(key, &[("min", &min.to_string()), ("max", &max.to_string())])
}

/// Ghi chú cho người dùng từ báo cáo di chuyển; `None` khi không có gì cần nói.
fn migration_text(report: &crate::migrate::MigrationReport) -> Option<String> {
    report
        .notice()
        .map(|crate::migrate::MigrationNotice::SecretsReenter| {
            t("about.migrationSecrets").to_string()
        })
}

/// Dòng hiển thị của phiên bản lõi.
fn core_version_text(v: &CoreVersion) -> String {
    match v {
        CoreVersion::Unknown | CoreVersion::Loading => t("about.coreLoading").to_string(),
        CoreVersion::Known { version, python } => i18n::t_with(
            "about.coreValue",
            &[("version", version.as_str()), ("python", python.as_str())],
        ),
        CoreVersion::Failed => t("about.coreError").to_string(),
    }
}

impl SettingsPanel {
    /// Cửa sổ chính trao lõi cho Cài đặt để đọc phiên bản.
    pub fn set_core(
        &mut self,
        core: Option<std::sync::Arc<std::sync::Mutex<chef_rpc::supervisor::Supervisor>>>,
    ) {
        self.core = core;
    }

    /// Hỏi lõi `system.ping` trong luồng nền (một lần mỗi lần mở Cài đặt).
    fn read_core_version(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            self.core_version = CoreVersion::Failed;
            return;
        };
        self.core_version = CoreVersion::Loading;
        let task = cx.background_executor().spawn(async move {
            core.lock()
                .ok()
                .and_then(|sup| sup.request("system.ping", &serde_json::json!({})).ok())
                .and_then(|reply| core_version_of(&reply))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.core_version = result.unwrap_or(CoreVersion::Failed);
                cx.notify();
            });
        })
        .detach();
    }

    /// Kiểm tra bản mới trong luồng nền; không tự tải hay cập nhật (D36).
    pub fn check_update(&mut self, cx: &mut Context<Self>) {
        if self.update == UpdateUi::Checking {
            return;
        }
        self.update = UpdateUi::Checking;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            crate::update_check::fetch(&crate::update_check::releases_url())
                .and_then(|json| crate::update_check::interpret(app_version(), &json))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update = update_ui_of(result);
                cx.notify();
            });
        })
        .detach();
    }

    /// Đọc settings.json trong userData (hoặc thư mục thử nghiệm). Lỗi đọc không làm sập app.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (settings, read_error) = match Settings::load(&settings::user_data_dir()) {
            Ok(settings) => (Some(settings), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let (theme, language, save_dir) = match &settings {
            Some(s) => (
                s.theme(),
                s.language(),
                s.default_save_dir().map(str::to_string),
            ),
            None => (Theme::default(), Language::default(), None),
        };
        i18n::set_language(i18n::Lang::from_code(language.as_str()));
        let dir_input = cx.new(|cx| TextInput::new(cx, t("settings.defaultSaveDirPlaceholder")));
        let subscription = cx.subscribe(
            &dir_input,
            |this: &mut SettingsPanel, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let text = input.read(cx).text().to_string();
                    this.set_save_dir(&text, cx);
                }
            },
        );
        let user_input = cx.new(|cx| TextInput::new(cx, t("settings.userName")));
        let user_subscription = cx.subscribe(
            &user_input,
            |this: &mut SettingsPanel, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let text = input.read(cx).text().to_string();
                    this.set_user_name(&text, cx);
                }
            },
        );
        let tsa_input = cx.new(|cx| TextInput::new(cx, "https://…"));
        let tsa_subscription = cx.subscribe(
            &tsa_input,
            |this: &mut SettingsPanel, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let text = input.read(cx).text().to_string();
                    this.set_tsa_urls(&text, cx);
                }
            },
        );
        let cache_input = cx.new(|cx| TextInput::new(cx, "256"));
        let cache_subscription = cx.subscribe(
            &cache_input,
            |this: &mut SettingsPanel, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let text = input.read(cx).text().to_string();
                    this.set_cache_budget(&text, cx);
                }
            },
        );
        let idle_input = cx.new(|cx| TextInput::new(cx, "10"));
        let idle_subscription = cx.subscribe(
            &idle_input,
            |this: &mut SettingsPanel, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let text = input.read(cx).text().to_string();
                    this.set_core_idle(&text, cx);
                }
            },
        );
        SettingsPanel {
            settings,
            read_error,
            write_error: None,
            theme,
            language,
            save_dir,
            open: false,
            theme_handles: (0..3).map(|_| cx.focus_handle()).collect(),
            close_handle: cx.focus_handle(),
            open_logs_handle: cx.focus_handle(),
            open_data_handle: cx.focus_handle(),
            assoc_handles: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            update: UpdateUi::Idle,
            core: None,
            core_version: CoreVersion::Unknown,
            migration_note: None,
            update_handles: [cx.focus_handle(), cx.focus_handle()],
            return_to: None,
            dir_input,
            user_input,
            tsa_input,
            tsa_message: None,
            cache_input,
            cache_message: None,
            idle_input,
            idle_message: None,
            _idle_subscription: idle_subscription,
            _cache_subscription: cache_subscription,
            _user_subscription: user_subscription,
            _tsa_subscription: tsa_subscription,
            _subscription: subscription,
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn language(&self) -> Language {
        self.language
    }

    pub fn save_dir(&self) -> Option<&str> {
        self.save_dir.as_deref()
    }

    /// Chế độ sáng/tối đang áp dụng theo cài đặt giao diện.
    pub fn mode(&self) -> theme::Mode {
        theme::effective_mode(self.theme)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn compress_presets_raw(&self) -> serde_json::Value {
        self.settings
            .as_ref()
            .map(Settings::compress_presets_raw)
            .unwrap_or_default()
    }

    pub fn set_compress_presets(
        &mut self,
        presets: &[(String, serde_json::Value)],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(settings) = self.settings.as_mut() else {
            return Err(self.read_error.clone().unwrap_or_default());
        };
        settings.set_compress_presets(presets);
        cx.notify();
        settings.save().map_err(|error| error.to_string())
    }

    /// Giá trị của một khóa cấp cao nhất trong settings.json (`Null` khi chưa có hoặc không đọc được).
    pub fn value(&self, key: &str) -> serde_json::Value {
        self.settings
            .as_ref()
            .map(|s| s.value(key))
            .unwrap_or_default()
    }

    /// Thay một khóa cấp cao nhất và ghi settings.json.
    pub fn set_value(
        &mut self,
        key: &'static str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(settings) = self.settings.as_mut() else {
            return Err(self.read_error.clone().unwrap_or_default());
        };
        settings.set_value(key, value);
        cx.notify();
        settings.save().map_err(|error| error.to_string())
    }

    pub fn scan_presets(&self) -> Vec<(String, serde_json::Value)> {
        self.settings
            .as_ref()
            .map(Settings::scan_presets)
            .unwrap_or_default()
    }

    /// Thay danh sách preset scan và ghi settings.json.
    pub fn set_scan_presets(
        &mut self,
        presets: &[(String, serde_json::Value)],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(settings) = self.settings.as_mut() else {
            return Err(self.read_error.clone().unwrap_or_default());
        };
        settings.set_scan_presets(presets);
        cx.notify();
        settings.save().map_err(|error| error.to_string())
    }

    pub fn recent_files(&self) -> Vec<RecentFile> {
        self.settings
            .as_ref()
            .map(Settings::recent_files)
            .unwrap_or_default()
    }

    /// Ghi nhận một file vừa mở vào danh sách gần đây và ghi settings.json.
    pub fn record_recent(&mut self, path: &Path, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(settings) = self.settings.as_mut() else {
            return Ok(());
        };
        if settings
            .record_recent(path, &settings::now_iso_8601())
            .is_err()
        {
            return Ok(());
        }
        cx.notify();
        settings.save().map_err(|error| error.to_string())
    }

    /// Mở hộp thoại: tiêu điểm vào lựa chọn giao diện hiện tại, nhớ chỗ để trả về khi đóng.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        let text = self.save_dir.clone().unwrap_or_default();
        self.dir_input
            .update(cx, |input, cx| input.set_text(&text, cx));
        let user = self.value("userName").as_str().unwrap_or("").to_string();
        self.user_input
            .update(cx, |input, cx| input.set_text(&user, cx));
        let tsa = tsa_text(&self.value("tsaUrls"));
        self.tsa_input
            .update(cx, |input, cx| input.set_text(&tsa, cx));
        self.tsa_message = None;
        let cache = self.cache_budget_mb().to_string();
        self.cache_input
            .update(cx, |input, cx| input.set_text(&cache, cx));
        self.cache_message = None;
        let idle = core_idle_minutes(&self.value("coreIdleMinutes")).to_string();
        self.idle_input
            .update(cx, |input, cx| input.set_text(&idle, cx));
        self.idle_message = None;
        self.migration_note = migration_text(&crate::migrate::inspect(&settings::user_data_dir()));
        self.read_core_version(cx);
        self.return_to = window.focused(cx);
        self.open = true;
        window.focus(&self.theme_handles[theme_index(self.theme)], cx);
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        if let Some(focus) = self.return_to.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn save(&mut self) {
        self.write_error = match self.settings.as_mut().map(Settings::save) {
            Some(Err(error)) => Some(format!("Không lưu được cài đặt: {error}")),
            _ => None,
        };
    }

    /// Đổi giao diện: có hiệu lực ngay và được ghi.
    fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        if let Some(settings) = self.settings.as_mut() {
            settings.set_theme(theme);
        }
        self.save();
        cx.notify();
    }

    /// Đổi ngôn ngữ: chuỗi giao diện đổi ngay và được ghi.
    fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        i18n::set_language(i18n::Lang::from_code(language.as_str()));
        if let Some(settings) = self.settings.as_mut() {
            settings.set_language(language);
        }
        self.save();
        cx.notify();
    }

    /// Đặt tên người dùng (tối đa 80 ký tự) cho biến {user}; ghi ngay.
    fn set_user_name(&mut self, text: &str, cx: &mut Context<Self>) {
        let name: String = text.trim().chars().take(USER_NAME_MAX).collect();
        self.write_key("userName", serde_json::Value::String(name), cx);
    }

    /// Đặt danh sách máy chủ TSA từ ô nhập (Enter): kiểm, bỏ trùng, tối đa 5; sai thì báo và không ghi.
    fn set_tsa_urls(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse_tsa_input(text) {
            Ok(urls) => {
                self.write_key("tsaUrls", serde_json::json!(urls), cx);
                self.tsa_message = Some(t("settings.tsa.saved"));
            }
            Err(message) => self.tsa_message = Some(message),
        }
        cx.notify();
    }

    /// Trần cache đang lưu, MB; chưa đặt hoặc ngoài khoảng thì là mặc định.
    pub fn cache_budget_mb(&self) -> u32 {
        cache_mb_of(&self.value("cacheBudgetMb")).unwrap_or(CACHE_MB_DEFAULT)
    }

    /// Trần cache theo byte khi người dùng đã đặt; `None` khi dùng mặc định của app.
    pub fn cache_budget_bytes(&self) -> Option<usize> {
        cache_mb_of(&self.value("cacheBudgetMb")).map(|mb| mb as usize * 1024 * 1024)
    }

    /// Đặt trần cache từ ô nhập (Enter): sai thì báo, không ghi; đúng thì ghi và có hiệu lực ngay.
    fn set_cache_budget(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse_cache_mb(text) {
            Ok(mb) => {
                self.write_key("cacheBudgetMb", serde_json::json!(mb), cx);
                self.cache_message = Some(t("settings.cache.saved"));
            }
            Err(message) => self.cache_message = Some(message),
        }
        cx.notify();
    }

    /// Danh sách mẫu chữ ký đã lưu (`signTemplates`).
    pub fn sign_templates(&self) -> Vec<serde_json::Value> {
        self.value("signTemplates")
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// Id mẫu chữ ký mặc định (`signTemplateDefault`), rỗng nếu chưa chọn.
    pub fn sign_template_default(&self) -> String {
        self.value("signTemplateDefault")
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// Ghi danh sách mẫu chữ ký và mẫu mặc định (R6.11).
    pub fn set_sign_templates(
        &mut self,
        list: Vec<serde_json::Value>,
        default_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.write_key("signTemplates", serde_json::Value::Array(list), cx);
        self.write_key("signTemplateDefault", serde_json::json!(default_id), cx);
    }

    /// Nhớ lý do ký vừa dùng (R6.14): đưa lên đầu danh sách `signReasons`, tối đa 5.
    pub fn remember_sign_reason(&mut self, reason: &str, cx: &mut Context<Self>) {
        let saved = crate::sign_dialogs::remembered_reasons_of(&self.value("signReasons"));
        if let Some(list) = crate::sign_dialogs::remember_reason(&saved, reason) {
            self.write_key("signReasons", serde_json::json!(list), cx);
        }
    }

    /// Nhớ chữ mốc vừa dùng để đặt chữ ký (R6.20): đưa lên đầu `signAnchors`, tối đa 8, hoa thường và
    /// dấu không tạo mục thứ hai.
    pub fn remember_sign_anchor(&mut self, text: &str, cx: &mut Context<Self>) {
        let saved = crate::sign_anchor::remembered_anchors_of(&self.value("signAnchors"));
        let list = crate::sign_anchor::remember_anchor(&saved, text);
        if list != saved {
            self.write_key("signAnchors", serde_json::json!(list), cx);
        }
    }

    /// Nơi ký mặc định đã dùng gần nhất (`signDefaultLocation`, R6.14).
    pub fn sign_default_location(&self) -> String {
        self.value("signDefaultLocation")
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    }

    /// Ghi nơi ký mặc định khi không rỗng (R6.14).
    pub fn set_sign_default_location(&mut self, location: &str, cx: &mut Context<Self>) {
        let trimmed: String = location.trim().chars().take(200).collect();
        if !trimmed.is_empty() {
            self.write_key("signDefaultLocation", serde_json::json!(trimmed), cx);
        }
    }

    /// Đặt thời gian lõi tự tắt từ ô nhập (Enter): sai thì báo, không ghi; áp dụng từ lần mở app sau.
    fn set_core_idle(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse_idle_minutes(text) {
            Ok(minutes) => {
                self.write_key("coreIdleMinutes", serde_json::json!(minutes), cx);
                self.idle_message = Some(t("settings.idle.saved"));
            }
            Err(message) => self.idle_message = Some(message),
        }
        cx.notify();
    }

    fn write_key(&mut self, key: &'static str, value: serde_json::Value, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.as_mut() {
            settings.set_value(key, value);
        }
        self.save();
        cx.notify();
    }

    /// Đặt thư mục lưu mặc định từ ô nhập (Enter). Chuỗi rỗng là bỏ thư mục mặc định.
    fn set_save_dir(&mut self, text: &str, cx: &mut Context<Self>) {
        let dir = text.trim();
        self.save_dir = (!dir.is_empty()).then(|| dir.to_string());
        if let Some(settings) = self.settings.as_mut() {
            settings.set_default_save_dir(self.save_dir.as_deref());
        }
        self.save();
        cx.notify();
    }
}

/// Khoảng trần cache cho phép, MB, và giá trị mặc định (khớp `CACHE_BUDGET` 256 MB của viewer).
pub const CACHE_MB_MIN: u32 = 64;
pub const CACHE_MB_MAX: u32 = 4096;
pub const CACHE_MB_DEFAULT: u32 = 256;

/// Trần đã lưu nếu là số nguyên trong khoảng cho phép.
fn cache_mb_of(value: &serde_json::Value) -> Option<u32> {
    let n = value.as_u64()?;
    (u64::from(CACHE_MB_MIN)..=u64::from(CACHE_MB_MAX))
        .contains(&n)
        .then_some(n as u32)
}

/// Đọc ô trần cache (MB). `Err` là thông điệp đã dịch.
fn parse_cache_mb(text: &str) -> Result<u32, String> {
    match text.trim().parse::<u32>() {
        Ok(n) if (CACHE_MB_MIN..=CACHE_MB_MAX).contains(&n) => Ok(n),
        _ => Err(i18n::t_with(
            "settings.cache.invalid",
            &[
                ("min", &CACHE_MB_MIN.to_string()),
                ("max", &CACHE_MB_MAX.to_string()),
            ],
        )),
    }
}

/// Khoảng thời gian tự tắt lõi cho phép, phút, và mặc định (khớp `idle_stop` 600 giây của giám sát).
pub const IDLE_MIN: u32 = 1;
pub const IDLE_MAX: u32 = 240;
pub const IDLE_DEFAULT: u32 = 10;

/// Số phút đã lưu nếu hợp lệ, không thì mặc định. Dùng cả lúc khởi động app (main.rs).
pub fn core_idle_minutes(value: &serde_json::Value) -> u32 {
    value
        .as_u64()
        .filter(|n| (u64::from(IDLE_MIN)..=u64::from(IDLE_MAX)).contains(n))
        .map_or(IDLE_DEFAULT, |n| n as u32)
}

/// Đọc ô thời gian tự tắt lõi (phút). `Err` là thông điệp đã dịch.
fn parse_idle_minutes(text: &str) -> Result<u32, String> {
    match text.trim().parse::<u32>() {
        Ok(n) if (IDLE_MIN..=IDLE_MAX).contains(&n) => Ok(n),
        _ => Err(i18n::t_with(
            "settings.idle.invalid",
            &[
                ("min", &IDLE_MIN.to_string()),
                ("max", &IDLE_MAX.to_string()),
            ],
        )),
    }
}

/// Độ dài tối đa của tên người dùng (khớp Electron).
const USER_NAME_MAX: usize = 80;

/// Danh sách TSA đang lưu thành một dòng, ngăn cách bằng "; ".
fn tsa_text(value: &serde_json::Value) -> String {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

/// Đọc ô TSA (ngăn cách bằng `;`, `,` hoặc xuống dòng). `Err` là thông điệp đã dịch, không ghi gì.
fn parse_tsa_input(text: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = text
        .split([';', ',', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let cleaned = crate::sign_request::clean_tsa_urls(&parts);
    if !cleaned.invalid.is_empty() {
        return Err(i18n::t_with(
            "settings.tsa.invalid",
            &[("list", &cleaned.invalid.join(", "))],
        ));
    }
    if cleaned.too_many {
        return Err(i18n::t_with(
            "settings.tsa.tooMany",
            &[("max", &crate::sign_request::MAX_TSA_URLS.to_string())],
        ));
    }
    Ok(cleaned.urls)
}

fn theme_index(theme: Theme) -> usize {
    match theme {
        Theme::System => 0,
        Theme::Light => 1,
        Theme::Dark => 2,
    }
}

fn theme_from_index(index: usize) -> Theme {
    match index {
        1 => Theme::Light,
        2 => Theme::Dark,
        _ => Theme::System,
    }
}

fn language_index(language: Language) -> usize {
    match language {
        Language::Vi => 0,
        Language::En => 1,
    }
}

fn language_from_index(index: usize) -> Language {
    match index {
        1 => Language::En,
        _ => Language::Vi,
    }
}

/// Một nhãn của phần giao diện: chữ nhỏ đậm phía trên điều khiển.
fn field(label: SharedString, control: impl IntoElement, dark: bool) -> impl IntoElement {
    let muted = if dark {
        chef_theme::dark::C_TEXT_2
    } else {
        chef_theme::light::C_TEXT_2
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(chef_theme::shared::TEXT_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgba(chef_ui::button::pack(muted)))
                .child(label),
        )
        .child(control)
}

/// Dựng hộp thoại nếu đang mở. Mọi thay đổi đi qua `panel`, nơi duy nhất ghi file.
pub fn build(panel: &Entity<SettingsPanel>, window: &mut Window, cx: &mut App) -> Option<Dialog> {
    let (
        theme,
        language,
        dark,
        errors,
        theme_handles,
        close_handle,
        dir_input,
        about_handles,
        update,
        extra,
        core_text,
        migration_note,
    ) = {
        let state = panel.read(cx);
        if !state.open {
            return None;
        }
        (
            state.theme,
            state.language,
            theme::is_dark(state.mode()),
            [state.read_error.clone(), state.write_error.clone()],
            state.theme_handles.clone(),
            state.close_handle.clone(),
            state.dir_input.clone(),
            [
                state.open_logs_handle.clone(),
                state.open_data_handle.clone(),
                state.assoc_handles[0].clone(),
                state.assoc_handles[1].clone(),
                state.assoc_handles[2].clone(),
                state.update_handles[0].clone(),
                state.update_handles[1].clone(),
            ],
            state.update.clone(),
            (
                state.user_input.clone(),
                state.tsa_input.clone(),
                state.tsa_message.clone(),
                state.cache_input.clone(),
                state.cache_message.clone(),
                state.idle_input.clone(),
                state.idle_message.clone(),
            ),
            core_version_text(&state.core_version),
            state.migration_note.clone(),
        )
    };
    let (user_input, tsa_input, tsa_message, cache_input, cache_message, idle_input, idle_message) =
        extra;
    let theme_items: Vec<ToggleItem> = [
        "settings.themeSystem",
        "settings.themeLight",
        "settings.themeDark",
    ]
    .iter()
    .enumerate()
    .map(|(i, key)| {
        ToggleItem::new(
            format!("settings-theme-{i}"),
            theme_handles[i].clone(),
            t(key),
        )
    })
    .collect();
    let theme_panel = panel.clone();
    let theme_group = ToggleGroup::new("settings-theme", t("settings.theme"), theme_items)
        .selected(theme_index(theme))
        .dark(dark)
        .on_change(move |index, _, cx| {
            theme_panel.update(cx, |this, cx| this.set_theme(theme_from_index(index), cx));
        });

    let language_focus = select::trigger_focus(LANGUAGE_SELECT, window, cx);
    let language_panel = panel.clone();
    let language_select = Select::new(
        LANGUAGE_SELECT,
        t("settings.language"),
        vec![
            SharedString::from("Tiếng Việt"),
            SharedString::from("English"),
        ],
    )
    .selected(language_index(language))
    .dark(dark)
    .on_change(move |index, _, cx| {
        language_panel.update(cx, |this, cx| {
            this.set_language(language_from_index(index), cx)
        });
    });

    let dir_focus = dir_input.read(cx).focus_handle(cx);
    let dir_field =
        TextField::new("settings-save-dir", t("settings.defaultSaveDir"), dir_input).dark(dark);

    let user_focus = user_input.read(cx).focus_handle(cx);
    let user_field =
        TextField::new("settings-user-name", t("settings.userName"), user_input).dark(dark);
    let idle_focus = idle_input.read(cx).focus_handle(cx);
    let idle_field =
        TextField::new("settings-idle", t("settings.idle.label"), idle_input).dark(dark);
    let cache_focus = cache_input.read(cx).focus_handle(cx);
    let cache_field =
        TextField::new("settings-cache", t("settings.cache.label"), cache_input).dark(dark);
    let tsa_focus = tsa_input.read(cx).focus_handle(cx);
    let tsa_field = TextField::new("settings-tsa", t("settings.tsa.label"), tsa_input).dark(dark);

    let hint_color = if dark {
        chef_theme::dark::C_TEXT_3
    } else {
        chef_theme::light::C_TEXT_3
    };
    let hint = div()
        .text_size(px(chef_theme::shared::TEXT_SM))
        .text_color(rgba(chef_ui::button::pack(hint_color)))
        .child(t("settings.defaultSaveDirHint"));

    let danger = if dark {
        chef_theme::dark::C_DANGER
    } else {
        chef_theme::light::C_DANGER
    };
    let error_lines = errors.into_iter().flatten().map(|message| {
        div()
            .mb(px(12.))
            .text_size(px(chef_theme::shared::TEXT_SM))
            .text_color(rgba(chef_ui::button::pack(danger)))
            .child(message)
    });

    let dismiss_panel = panel.clone();
    let close_panel = panel.clone();
    let mut tab_order = theme_handles;
    tab_order.push(language_focus);
    tab_order.push(dir_focus);
    tab_order.push(user_focus);
    tab_order.push(tsa_focus);
    tab_order.push(cache_focus);
    tab_order.push(idle_focus);
    tab_order.extend(about_handles.iter().cloned());
    let [
        logs_handle,
        data_handle,
        reg_handle,
        unreg_handle,
        default_handle,
        check_handle,
        release_handle,
    ] = about_handles;
    let mut dialog = Dialog::new("settings", t("settings.title"), Width::Md, dark)
        .scrollable(true)
        .close("settings-close", close_handle.clone(), t("common.close"))
        .tab_order(tab_order)
        .on_dismiss(move |window, cx| {
            dismiss_panel.update(cx, |this, cx| this.close(window, cx));
        });
    for line in error_lines {
        dialog = dialog.child(line);
    }
    let hint_line = |text: String| {
        div()
            .text_size(px(chef_theme::shared::TEXT_SM))
            .text_color(rgba(chef_ui::button::pack(hint_color)))
            .child(text)
    };
    let form_rows = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(14.))
        .child(theme_group)
        .child(field(t("settings.language").into(), language_select, dark))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(dir_field)
                .child(hint),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(user_field)
                .child(hint_line(t("settings.userNameHint"))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(tsa_field)
                .child(hint_line(
                    tsa_message.unwrap_or_else(|| t("settings.tsa.hint")),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(cache_field)
                .child(hint_line(cache_message.unwrap_or_else(|| {
                    range_hint("settings.cache.hint", CACHE_MB_MIN, CACHE_MB_MAX)
                }))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(idle_field)
                .child(hint_line(idle_message.unwrap_or_else(|| {
                    range_hint("settings.idle.hint", IDLE_MIN, IDLE_MAX)
                }))),
        );
    let dialog = dialog
        .child(form_rows)
        .child(about_section(
            core_text,
            migration_note,
            logs_handle,
            data_handle,
            [reg_handle, unreg_handle, default_handle],
            dark,
        ))
        .child(update_row(
            panel,
            update,
            [check_handle, release_handle],
            dark,
        ))
        .action(
            Button::new("settings-done", close_handle)
                .variant(Variant::Primary)
                .label(t("common.close"))
                .dark(dark)
                .on_click(move |_, window, cx| {
                    close_panel.update(cx, |this, cx| this.close(window, cx));
                }),
        );
    Some(dialog)
}

/// Phiên bản của app (khớp `version` trong Cargo workspace).
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Mở một thư mục trong Explorer. Lỗi (không có thư mục, không chạy được Explorer) chỉ ghi nhật ký.
fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(not(windows))]
    let program = "xdg-open";
    if let Err(error) = std::process::Command::new(program).arg(path).spawn() {
        crate::logging::info(&format!(
            "không mở được thư mục {}: {error}",
            path.display()
        ));
    }
}

/// Mục Giới thiệu (R9.06): phiên bản, môi trường, ghi chú dùng cá nhân, giấy phép, hai nút mở thư mục.
fn about_section(
    core_text: String,
    migration_note: Option<String>,
    logs: FocusHandle,
    data: FocusHandle,
    assoc: [FocusHandle; 3],
    dark: bool,
) -> impl IntoElement {
    let (text, muted, border) = if dark {
        (
            chef_theme::dark::C_TEXT,
            chef_theme::dark::C_TEXT_2,
            chef_theme::dark::C_BORDER,
        )
    } else {
        (
            chef_theme::light::C_TEXT,
            chef_theme::light::C_TEXT_2,
            chef_theme::light::C_BORDER,
        )
    };
    let line = move |label: String, value: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgba(chef_ui::button::pack(muted)))
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_MD))
                    .text_color(rgba(chef_ui::button::pack(text)))
                    .child(value),
            )
    };
    let data_dir = settings::user_data_dir();
    let logs_dir = data_dir.join("logs");
    div()
        .mt(px(20.))
        .pt(px(16.))
        .border_t_1()
        .border_color(rgba(chef_ui::button::pack(border)))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_size(px(chef_theme::shared::TEXT_MD))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgba(chef_ui::button::pack(text)))
                .child(format!(
                    "{} · {}",
                    t("about.tab"),
                    format_args!("Chef PDF {}", app_version())
                )),
        )
        .child(line(
            t("about.runtime").to_string(),
            "Rust · GPUI · PDFium".to_string(),
        ))
        .child(line(t("about.core").to_string(), core_text))
        .child(line(
            t("about.licences").to_string(),
            t("about.licencesValue").to_string(),
        ))
        .when_some(migration_note, |d, note| {
            chef_ui::a11y::register(chef_ui::a11y::Registered {
                id: "about-migration-note".into(),
                role: "status",
                name: t("about.tab"),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(note.to_string()),
                bounds: None,
            });
            d.child(
                div()
                    .id("about-migration-note")
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgba(chef_ui::button::pack(text)))
                    .child(note),
            )
        })
        .child(
            div()
                .text_size(px(chef_theme::shared::TEXT_SM))
                .text_color(rgba(chef_ui::button::pack(muted)))
                .child(t("about.personal")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(
                    Button::new("about-open-logs", logs)
                        .label(t("about.openLogs"))
                        .dark(dark)
                        .on_click(move |_, _, _| open_folder(&logs_dir)),
                )
                .child(
                    Button::new("about-open-data", data)
                        .label(t("about.openDataDir"))
                        .dark(dark)
                        .on_click(move |_, _, _| open_folder(&data_dir)),
                ),
        )
        .children(assoc_row(assoc, dark))
}

/// Hàng nút "Mở bằng Chef PDF" (R9.02). Chỉ có trên Windows.
#[cfg(windows)]
fn assoc_row(handles: [FocusHandle; 3], dark: bool) -> Option<impl IntoElement> {
    let [register, unregister, defaults] = handles;
    let exe = std::env::current_exe().ok()?;
    Some(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .child(
                Button::new("about-assoc-register", register)
                    .label(t("about.registerOpenWith"))
                    .dark(dark)
                    .on_click(move |_, _, _| {
                        if let Err(error) =
                            crate::file_assoc::register(&exe, crate::file_assoc::CLASSES_ROOT)
                        {
                            crate::logging::info(&error);
                        }
                    }),
            )
            .child(
                Button::new("about-assoc-unregister", unregister)
                    .label(t("about.unregisterOpenWith"))
                    .dark(dark)
                    .on_click(move |_, _, _| {
                        crate::file_assoc::unregister(crate::file_assoc::CLASSES_ROOT)
                    }),
            )
            .child(
                Button::new("about-assoc-default", defaults)
                    .label(t("about.defaultApps"))
                    .dark(dark)
                    .on_click(move |_, _, _| crate::file_assoc::open_default_apps_settings()),
            ),
    )
}

#[cfg(not(windows))]
fn assoc_row(_handles: [FocusHandle; 3], _dark: bool) -> Option<gpui::Empty> {
    None
}

/// Hàng kiểm tra bản mới (R9.08): nút kiểm tra, kết quả và, khi có bản mới, nút mở trang tải.
fn update_row(
    panel: &Entity<SettingsPanel>,
    state: UpdateUi,
    handles: [FocusHandle; 2],
    dark: bool,
) -> impl IntoElement {
    let muted = if dark {
        chef_theme::dark::C_TEXT_2
    } else {
        chef_theme::light::C_TEXT_2
    };
    let [check, release] = handles;
    let busy = state == UpdateUi::Checking;
    let check_panel = panel.clone();
    let mut row = div().mt(px(10.)).flex().flex_col().gap(px(8.)).child(
        div().flex().child(
            Button::new("about-check-update", check)
                .label(if busy {
                    t("about.updateChecking")
                } else {
                    t("about.checkUpdate")
                })
                .dark(dark)
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    check_panel.update(cx, |this, cx| this.check_update(cx));
                }),
        ),
    );
    if let UpdateUi::Done { message, url } = state {
        chef_ui::a11y::register(chef_ui::a11y::Registered {
            id: "about-update-status".into(),
            role: "status",
            name: t("about.checkUpdate"),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: Some(message.clone()),
            bounds: None,
        });
        row = row.child(
            div()
                .text_size(px(chef_theme::shared::TEXT_SM))
                .text_color(rgba(chef_ui::button::pack(muted)))
                .child(message),
        );
        if let Some(url) = url {
            row = row.child(
                div().flex().child(
                    Button::new("about-open-release", release)
                        .label(t("about.openRelease"))
                        .dark(dark)
                        .on_click(move |_, _, _| open_url(&url)),
                ),
            );
        }
    }
    row
}

/// Mở một địa chỉ web bằng trình duyệt mặc định. Chỉ nhận http(s).
fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(windows)]
    let result = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(not(windows))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(error) = result {
        crate::logging::info(&format!("không mở được {url}: {error}"));
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;
    use crate::update_check::UpdateStatus;

    #[test]
    fn update_messages_cover_every_outcome_without_a_token() {
        let UpdateUi::Done { message, url } = update_ui_of(Ok(UpdateStatus::UpToDate)) else {
            panic!("UpToDate")
        };
        assert!(message.contains(app_version()) && url.is_none());
        let UpdateUi::Done { message, url } = update_ui_of(Ok(UpdateStatus::Newer {
            version: "9.9.9".into(),
            url: "https://example.test/r".into(),
        })) else {
            panic!("Newer")
        };
        assert!(message.contains("9.9.9"));
        assert_eq!(url.as_deref(), Some("https://example.test/r"));
        let UpdateUi::Done { message, .. } = update_ui_of(Err("mất mạng".into())) else {
            panic!("Err")
        };
        assert!(message.contains("mất mạng"), "lỗi mạng báo rõ: {message}");
        assert!(matches!(
            update_ui_of(Ok(UpdateStatus::NoReleases)),
            UpdateUi::Done { url: None, .. }
        ));
    }

    #[test]
    fn range_hints_fill_their_placeholders() {
        for key in ["settings.cache.hint", "settings.idle.hint"] {
            let text = range_hint(key, 3, 99);
            assert!(!text.contains("{{"), "{key}: {text}");
            assert!(text.contains('3') && text.contains("99"), "{key}: {text}");
        }
    }

    #[test]
    fn migration_note_only_when_secrets_need_reentry() {
        let mut report = crate::migrate::MigrationReport {
            has_settings: true,
            has_unclosed_sessions: false,
            has_library: true,
            needs_secret_reentry: false,
        };
        assert_eq!(migration_text(&report), None);
        report.needs_secret_reentry = true;
        let text = migration_text(&report).expect("có ghi chú");
        assert!(text.contains("PFX"), "{text}");
    }

    #[test]
    fn cache_budget_parses_and_rejects_out_of_range() {
        assert_eq!(parse_cache_mb(" 512 "), Ok(512));
        assert_eq!(parse_cache_mb("64"), Ok(64));
        assert_eq!(parse_cache_mb("4096"), Ok(4096));
        for bad in ["", "63", "4097", "abc", "-5", "1.5", "99999999999"] {
            assert!(parse_cache_mb(bad).is_err(), "{bad}");
        }
        assert_eq!(cache_mb_of(&serde_json::json!(300)), Some(300));
        assert_eq!(cache_mb_of(&serde_json::json!(10)), None);
        assert_eq!(cache_mb_of(&serde_json::json!("300")), None);
        assert_eq!(cache_mb_of(&serde_json::Value::Null), None);
        assert_eq!(CACHE_MB_DEFAULT as usize * 1024 * 1024, 256 * 1024 * 1024);
    }

    #[test]
    fn core_idle_parses_and_falls_back_to_the_default() {
        assert_eq!(parse_idle_minutes(" 30 "), Ok(30));
        assert_eq!(parse_idle_minutes("1"), Ok(1));
        assert_eq!(parse_idle_minutes("240"), Ok(240));
        for bad in ["", "0", "241", "x", "-1", "2.5"] {
            assert!(parse_idle_minutes(bad).is_err(), "{bad}");
        }
        assert_eq!(core_idle_minutes(&serde_json::json!(45)), 45);
        assert_eq!(core_idle_minutes(&serde_json::json!(0)), IDLE_DEFAULT);
        assert_eq!(core_idle_minutes(&serde_json::json!("9")), IDLE_DEFAULT);
        assert_eq!(core_idle_minutes(&serde_json::Value::Null), IDLE_DEFAULT);
        assert_eq!(IDLE_DEFAULT * 60, 600);
    }

    #[test]
    fn cache_keys_exist_in_both_languages() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in [
                "settings.cache.label",
                "settings.cache.hint",
                "settings.cache.saved",
                "settings.cache.invalid",
                "settings.idle.label",
                "settings.idle.hint",
                "settings.idle.saved",
                "settings.idle.invalid",
                "about.migrationSecrets",
            ] {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn core_version_reads_the_ping_reply() {
        let ok = serde_json::json!({"version": "0.9.1", "python": "3.12.4"});
        assert_eq!(
            core_version_of(&ok),
            Some(CoreVersion::Known {
                version: "0.9.1".into(),
                python: "3.12.4".into()
            })
        );
        assert_eq!(core_version_of(&serde_json::json!({"version": "1"})), None);
        assert_eq!(core_version_of(&serde_json::json!("ok")), None);
        let shown = core_version_text(&core_version_of(&ok).unwrap());
        assert!(shown.contains("0.9.1") && shown.contains("3.12.4"));
        assert!(!core_version_text(&CoreVersion::Failed).is_empty());
    }

    #[test]
    fn about_and_update_keys_exist_in_both_languages() {
        let keys = [
            "about.checkUpdate",
            "about.updateChecking",
            "about.updateUpToDate",
            "about.updateNewer",
            "about.updateNone",
            "about.updateError",
            "about.openRelease",
            "about.registerOpenWith",
            "about.unregisterOpenWith",
            "about.defaultApps",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn open_url_ignores_non_http_schemes() {
        // Không panic và không chạy gì với đường dẫn lạ (file:, ms-settings:, chuỗi rỗng).
        open_url("");
        open_url("file:///C:/Windows/System32/calc.exe");
    }
}

#[cfg(test)]
mod tsa_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tsa_text_round_trips_and_validates() {
        assert_eq!(tsa_text(&json!([])), "");
        assert_eq!(tsa_text(&serde_json::Value::Null), "");
        assert_eq!(
            tsa_text(&json!(["https://a.com/", "http://b.com/ts"])),
            "https://a.com/; http://b.com/ts"
        );
        // Ngăn cách bằng ; , hoặc xuống dòng; bỏ trùng; chuẩn hóa như Electron.
        assert_eq!(
            parse_tsa_input("HTTPS://A.com ; https://a.com/,\nhttp://b.com/ts"),
            Ok(vec![
                "https://a.com/".to_string(),
                "http://b.com/ts".to_string()
            ])
        );
        assert_eq!(parse_tsa_input("   "), Ok(vec![]));
    }

    #[test]
    fn tsa_input_rejects_bad_or_too_many_without_partial_result() {
        let err = parse_tsa_input("https://a.com; ftp://x; khong-phai-url").unwrap_err();
        assert!(
            err.contains("ftp://x") && err.contains("khong-phai-url"),
            "{err}"
        );
        let many = (0..6)
            .map(|i| format!("https://t{i}.com"))
            .collect::<Vec<_>>()
            .join(";");
        let err = parse_tsa_input(&many).unwrap_err();
        assert!(err.contains('5'), "{err}");
    }

    #[test]
    fn tsa_and_user_keys_exist_in_both_languages() {
        let keys = [
            "settings.userName",
            "settings.userNameHint",
            "settings.tsa.label",
            "settings.tsa.hint",
            "settings.tsa.invalid",
            "settings.tsa.tooMany",
            "settings.tsa.saved",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
