//! Hộp thoại "Ký tài liệu" viết tay (TASKS_RUST R6.14, R6.17, R6.20–R6.23 một phần; FEATURES I26,
//! I27, I30): ký bằng file chứng thư `.pfx`/`.p12` hoặc chứng thư trong kho Windows với `sign.pades`,
//! qua `ApplyRevision` (một bước mới, sau đó tài liệu chuyển sang trạng thái đã ký). Chọn chứng thư,
//! mật khẩu (ẩn, không lưu; lõi không ghi vào nhật ký), lý do, nơi ký, cấp độ (B-B hoặc B-T với máy chủ
//! TSA trong Cài đặt), chứng nhận, mẫu chữ ký, định dạng ngày giờ và vị trí: ẩn, góc phải dưới trang
//! đang xem, dưới chữ mốc, hoặc ô ký có sẵn (chọn ô trống cụ thể, xem danh sách người ký; R6.23).
//! Tham số do `sign_request::build_sign_request` dựng.
//!
//! Chưa có: token (R6.05), kéo khung lên trang.
//! Lý do: lý do có sẵn và lý do đã nhập gần đây hiện thành nút bấm điền vào ô (R6.14).

use chef_ui::button::{Button, Size};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::i18n::{t, t_with};
use chef_ui::select::{self, Select};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::{Value, json};

use crate::cert_model::{Expiry, StoreRow, store_rows};
use crate::custom_dialogs::{self, Custom};
use crate::initials_model::InitialsForm;
use crate::process::{
    Colors, JobFail, ProcessContext, ProcessEvent, ProcessView, Runner, select_field, spawn_job,
    wire,
};
use crate::sig_multi::{FieldRow, PickError, empty_rows, field_rows, pick_field, stacked_rect};
use crate::sign_anchor::{
    AnchorForm, DIALOG_MATCHES, DIALOG_POSITIONS, MAX_RECENT_ANCHORS, match_count, pick_match,
    place_from_anchor_params, remembered_anchors_of, validate_anchor_form,
};
use crate::sign_request::{
    CertifyMode, DigestName, ResolvedPlacement, SignLevel, SignOptionsDraft, SignRequestError,
    SignStamps, SignerChoice, build_sign_request, stamp_steps_of, with_stamps,
};
use crate::stamp_model::SeamForm;
use crate::template_studio_model::Slot;
use crate::viewer::Viewer;

/// Số lý do đã nhập được nhớ (mới nhất trước) và số nút lý do tối đa trong hộp thoại.
pub const REMEMBERED_REASONS: usize = 5;
pub const REASON_CHIPS: usize = 8;
const REASON_MAX_CHARS: usize = 200;
/// Khóa i18n của các lý do có sẵn.
const PRESET_REASON_KEYS: [&str; 3] = [
    "signDoc.reasonAgree",
    "signDoc.reasonAuthor",
    "signDoc.reasonApprove",
];

/// Lý do đã nhớ từ giá trị `signReasons` của cài đặt (mảng chuỗi); bỏ rỗng và trùng.
pub fn remembered_reasons_of(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let r = r.trim();
        if !r.is_empty() && !out.iter().any(|x| x == r) && out.len() < REMEMBERED_REASONS {
            out.push(r.to_string());
        }
    }
    out
}

/// Danh sách nút lý do: lý do đã nhớ trước (mới nhất đầu), rồi lý do có sẵn chưa trùng, tối đa `REASON_CHIPS`.
pub fn reason_choices(remembered: &[String], presets: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in remembered.iter().chain(presets) {
        if !out.iter().any(|x| x == r) {
            out.push(r.clone());
        }
    }
    out.truncate(REASON_CHIPS);
    out
}

/// Thêm `reason` vào đầu danh sách đã nhớ: bỏ rỗng, cắt tối đa 200 ký tự, bỏ trùng, giữ `REMEMBERED_REASONS`.
/// `None` khi lý do rỗng (không có gì để nhớ).
pub fn remember_reason(remembered: &[String], reason: &str) -> Option<Vec<String>> {
    let reason: String = reason.trim().chars().take(REASON_MAX_CHARS).collect();
    if reason.is_empty() {
        return None;
    }
    let mut out = vec![reason.clone()];
    out.extend(remembered.iter().filter(|r| **r != reason).cloned());
    out.truncate(REMEMBERED_REASONS);
    Some(out)
}

/// Cách đặt ảnh trong khung chữ ký nhìn thấy: (`layout` của lõi, khóa i18n). Chỉ số 0 là không dùng ảnh.
pub const IMAGE_LAYOUTS: [(&str, &str); 4] = [
    ("text-only", "signDoc.imageNone"),
    ("image-left", "signDoc.imageLeft"),
    ("image-right", "signDoc.imageRight"),
    ("image-background", "signDoc.imageBackground"),
];

/// Định dạng ngày giờ trong khung chữ ký (R6.14): (mẫu của lõi, khóa i18n). Chỉ số 0 là mặc định của lõi.
pub const DATE_FORMATS: [(&str, &str); 4] = [
    ("dd/MM/yyyy HH:mm:ss", "signDoc.dateDefault"),
    ("dd/MM/yyyy", "signDoc.dateShort"),
    ("'Ngày' dd 'tháng' MM 'năm' yyyy", "signDoc.dateWords"),
    ("yyyy-MM-dd HH:mm", "signDoc.dateIso"),
];

/// Mẫu hiển thị gửi cho lõi. Có `base` (mẫu đã lưu trong Studio) thì lấy nó (bỏ đường dẫn ảnh cũ) rồi áp
/// các lựa chọn của hộp thoại lên trên; không có thì chỉ ghi những gì khác mặc định (cách đặt ảnh + file ảnh,
/// định dạng ngày giờ, múi giờ). `None` khi mọi thứ là mặc định (lõi dùng khung chữ mặc định).
pub fn appearance_template(
    base: Option<&Value>,
    layout: usize,
    image: Option<&str>,
    date_format: usize,
    show_timezone: bool,
) -> Option<Value> {
    let mut template = match base {
        Some(b) => match crate::sign_template_model::to_wire(b) {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        },
        None => serde_json::Map::new(),
    };
    let had_base = base.is_some();
    let image_layout = IMAGE_LAYOUTS
        .get(layout)
        .copied()
        .map(|(name, _)| name)
        .filter(|name| *name != "text-only");
    match (image_layout, image.map(str::trim).filter(|p| !p.is_empty())) {
        (Some(name), Some(path)) => {
            template.insert("layout".into(), json!(name));
            template.insert("image".into(), json!({"path": path}));
        }
        _ if had_base => {
            template.insert("layout".into(), json!("text-only"));
        }
        _ => {}
    }
    if date_format > 0
        && let Some((pattern, _)) = DATE_FORMATS.get(date_format)
    {
        template.insert("dateFormat".into(), json!(pattern));
    }
    if show_timezone || had_base {
        template.insert("showTimezone".into(), json!(show_timezone));
    }
    (!template.is_empty()).then(|| Value::Object(template))
}

/// Chỉ số cách đặt ảnh (`IMAGE_LAYOUTS`) của một mẫu.
fn layout_index_of(template: &Value) -> usize {
    let name = template.get("layout").and_then(Value::as_str);
    IMAGE_LAYOUTS
        .iter()
        .position(|(n, _)| Some(*n) == name)
        .unwrap_or(0)
}

/// Chỉ số định dạng ngày giờ (`DATE_FORMATS`) của một mẫu; 0 khi là mặc định hoặc không có trong danh sách.
fn date_index_of(template: &Value) -> usize {
    let pattern = template.get("dateFormat").and_then(Value::as_str);
    DATE_FORMATS
        .iter()
        .position(|(p, _)| Some(*p) == pattern)
        .unwrap_or(0)
}

/// Số mẫu đã lưu hiện trong hộp thoại ký.
const TEMPLATE_CHOICES: usize = crate::sign_template_view::MAX_TEMPLATES;

/// Chỉ số mẫu trong danh sách (`1..=len`, `0` là mặc định của lõi): ưu tiên mẫu gắn với chứng thư
/// `fingerprint`, rồi tới mẫu mặc định `default_id`.
pub fn template_choice_for_cert(
    entries: &[Value],
    default_id: &str,
    fingerprint: Option<&str>,
) -> usize {
    let by_cert = crate::sign_template_view::bound_template(entries, fingerprint)
        .map(crate::template_studio_model::entry_id);
    let wanted = by_cert.or_else(|| {
        crate::template_studio_model::default_template_of(entries, default_id)
            .map(crate::template_studio_model::entry_id)
    });
    wanted
        .and_then(|id| {
            entries
                .iter()
                .position(|e| crate::template_studio_model::entry_id(e) == id)
        })
        .map_or(0, |i| i + 1)
}

/// Tên file để hiển thị (bỏ thư mục) để dòng không tràn khỏi hộp thoại.
fn shown_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .map_or_else(|| path.to_string(), str::to_string)
}

/// Tiền tố tên file tạm chứa ảnh thư viện đã giải mã.
pub const PICKED_PREFIX: &str = "chef-sigpick-";

/// File ảnh thư viện đã giải mã mà `params` của lệnh ký trỏ tới (ảnh chữ ký và logo của mẫu): chỉ file nằm
/// trong thư mục tạm và có tiền tố của ta, không bao giờ là file người dùng chọn.
pub fn picked_files(params: &Value) -> Vec<std::path::PathBuf> {
    ["/template/image/path", "/template/logo/path"]
        .iter()
        .filter_map(|p| params.pointer(p).and_then(Value::as_str))
        .map(std::path::PathBuf::from)
        .filter(|path| {
            let in_temp = path.parent() == Some(std::env::temp_dir().as_path());
            let ours = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PICKED_PREFIX));
            in_temp && ours
        })
        .collect()
}

/// Xóa các file ảnh thư viện đã giải mã của lệnh ký (gọi khi lệnh ký đã chạy xong, cả khi lỗi).
pub fn discard_picked_image(params: &Value) {
    for path in picked_files(params) {
        let _ = std::fs::remove_file(path);
    }
}

/// Đường dẫn file tạm mới cho ảnh thư viện đã giải mã.
fn picked_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "{PICKED_PREFIX}{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ))
}

/// Gắn logo (file đã giải mã) vào mẫu gửi lõi, như `materializeTemplate` của bản Electron.
pub fn with_logo(template: Option<Value>, path: &str) -> Value {
    let mut t = match template {
        Some(Value::Object(m)) => Value::Object(m),
        _ => json!({}),
    };
    t["logo"] = json!({"path": path, "fit": "contain", "opacity": 1});
    t
}

impl Drop for SignDocDialog {
    fn drop(&mut self) {
        // Ký xong thì lệnh ký còn cần file; nó tự xóa qua `discard_picked_image`. Hủy thì xóa ở đây.
        if !self.applied {
            self.drop_temp_image();
            self.drop_temp_logo();
        }
        self.lib_vault.lock();
    }
}

/// Hộp chữ ký nhìn thấy: 50 × 20 mm, lề 36 pt.
const BOX_W_PT: f64 = 50.0 * 72.0 / 25.4;
const BOX_H_PT: f64 = 20.0 * 72.0 / 25.4;
const MARGIN_PT: f64 = 36.0;

/// Hộp ở góc phải dưới của trang rộng `width` × cao `height` pt (gốc dưới trái). Trang quá nhỏ thì
/// thu hộp lại để luôn nằm trong trang.
pub fn bottom_right_rect(width: f64, height: f64) -> [f64; 4] {
    let bw = BOX_W_PT.min((width - 2.0 * MARGIN_PT).max(20.0));
    let bh = BOX_H_PT.min((height - 2.0 * MARGIN_PT).max(10.0));
    let x2 = (width - MARGIN_PT).max(bw);
    let y1 = MARGIN_PT.min((height - bh).max(0.0));
    [x2 - bw, y1, x2, y1 + bh]
}

/// Khung ký nhỏ nhất kéo được (pt, mỗi chiều).
const MIN_DRAG_PT: f64 = 12.0;

/// Đổi khung người dùng kéo trên trang (pt, gốc trên trái, `[x0, y0, x1, y1]`) sang rect PDF (gốc dưới trái)
/// cho `sign.pades`. `None` khi khung nhỏ hơn 12 pt mỗi chiều hoặc không hợp lệ (R6.17).
pub fn dragged_user_rect(rect: [f32; 4], page_height: f64) -> Option<[f64; 4]> {
    if rect.iter().any(|v| !v.is_finite()) || page_height <= 0.0 {
        return None;
    }
    let [x0, y0, x1, y1] = rect.map(f64::from);
    if x1 - x0 < MIN_DRAG_PT || y1 - y0 < MIN_DRAG_PT {
        return None;
    }
    Some([
        x0.max(0.0),
        (page_height - y1).max(0.0),
        x1,
        page_height - y0,
    ])
}

/// Địa chỉ TSA từ giá trị `tsaUrls` của cài đặt (mảng chuỗi); bỏ phần không phải chuỗi hay rỗng.
pub fn tsa_urls_of(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Chứng thư của kho Windows dùng để ký được: có khóa riêng, chưa hết hạn, có dấu vân tay.
pub fn signable(rows: &[StoreRow]) -> Vec<StoreRow> {
    rows.iter()
        .filter(|r| r.has_private_key && r.expiry != Expiry::Expired && r.thumbprint.len() == 40)
        .cloned()
        .collect()
}

/// Chế độ chứng nhận theo thứ tự nút và khóa i18n của nhãn.
const CERTIFY: [(CertifyMode, &str); 4] = [
    (CertifyMode::None, "sign.certify.none"),
    (CertifyMode::NoChanges, "sign.certify.noChanges"),
    (CertifyMode::FormFill, "sign.certify.formFill"),
    (CertifyMode::Annotate, "sign.certify.annotate"),
];

pub struct SignDocDialog {
    ctx: ProcessContext,
    /// 0 = file .pfx/.p12, 1 = kho chứng thư Windows.
    signer: usize,
    /// Chứng thư ký được của kho Windows; None khi chưa đọc.
    store: Option<Vec<StoreRow>>,
    store_choice: Option<usize>,
    store_focus: Vec<FocusHandle>,
    signer_focus: Vec<FocusHandle>,
    pfx_path: Option<String>,
    password: Entity<TextInput>,
    reason: Entity<TextInput>,
    /// Nút lý do gợi ý (đã nhớ + có sẵn) và tiêu điểm của từng nút.
    reasons: Vec<String>,
    reason_focus: Vec<FocusHandle>,
    location: Entity<TextInput>,
    /// 0 = ẩn, 1 = góc phải dưới, 2 = theo chữ mốc.
    placement: usize,
    anchor: Entity<TextInput>,
    /// Vị trí so với chữ mốc (chỉ số trong `DIALOG_POSITIONS`) và khớp dùng (`DIALOG_MATCHES`).
    anchor_pos: usize,
    anchor_which: usize,
    /// Chữ mốc đã dùng gần đây (mới nhất đầu) và tiêu điểm của từng nút.
    recent_anchors: Vec<String>,
    anchor_focus: Vec<FocusHandle>,
    /// Số khớp của lần tìm chữ mốc gần nhất (hiện cho người dùng biết có nhiều chỗ).
    anchor_found: Option<usize>,
    /// 0 = B-B, 1 = B-T.
    level: usize,
    /// Thứ tự trong `CERTIFY`: không, khóa mọi thay đổi, điền form, điền form và chú thích.
    certify: usize,
    /// Đóng dấu kèm (R6.26): dấu giáp lai (ảnh) và chữ ký nháy (chữ) trên mọi trang, đóng trước khi ký.
    seam_on: bool,
    seam_path: Option<String>,
    seam_focus: FocusHandle,
    seam_pick_focus: FocusHandle,
    initials_on: bool,
    initials_text: Entity<TextInput>,
    initials_focus: FocusHandle,
    tsa_urls: Vec<String>,
    error: Option<String>,
    pick_focus: FocusHandle,
    add_field_focus: FocusHandle,
    drag_box_focus: FocusHandle,
    /// Tên ô ký rỗng có sẵn sẽ ký vào (lõi vẽ khung ngay trong ô đó; không gửi page/rect).
    pending_field: Option<String>,
    /// Ô ký của tài liệu (R6.23), đọc khi chọn "Ô ký có sẵn"; None khi chưa đọc.
    fields: Option<Vec<FieldRow>>,
    /// Ô trống đã chọn, chỉ số trong `empty_rows(fields)`.
    field_choice: usize,
    /// Ảnh trong khung chữ ký nhìn thấy (R6.15 một phần): cách đặt và file ảnh.
    img_layout: usize,
    img_path: Option<String>,
    img_pick_focus: FocusHandle,
    /// Mẫu đã lưu trong Studio: danh sách và lựa chọn (0 là mặc định của lõi).
    tpl_entries: Vec<Value>,
    tpl_choice: usize,
    default_tpl_id: String,
    cert_fingerprint: Option<String>,
    cert_summary: Option<String>,
    read_cert_focus: FocusHandle,
    lib_vault: crate::sig_vault::Vault,
    lib: crate::sig_library::Library,
    lib_open: bool,
    lib_password: Entity<TextInput>,
    lib_note: Option<String>,
    lib_toggle_focus: FocusHandle,
    lib_unlock_focus: FocusHandle,
    lib_row_focus: Vec<FocusHandle>,
    img_label: Option<String>,
    img_temp: Option<std::path::PathBuf>,
    /// Ảnh đang hiện là ảnh lưu trong mẫu (`libraryRefs.image`), chưa bị người dùng thay.
    img_from_template: bool,
    /// Logo của mẫu đã giải mã cho lần ký này (R6.16); xóa sau khi ký xong hoặc khi hủy.
    logo_temp: Option<std::path::PathBuf>,
    logo_unlock_focus: FocusHandle,
    applied: bool,
    /// Định dạng ngày giờ (chỉ số trong `DATE_FORMATS`) và có kèm múi giờ không.
    date_format: usize,
    show_tz: bool,
    tz_focus: FocusHandle,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for SignDocDialog {}

impl ProcessView for SignDocDialog {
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

impl SignDocDialog {
    fn new(
        ctx: ProcessContext,
        tsa_urls: Vec<String>,
        reasons: Vec<String>,
        default_location: String,
        return_to: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let has_box = ctx.placed_box.is_some();
        let mut me = Self {
            reason_focus: (0..REASON_CHIPS).map(|_| cx.focus_handle()).collect(),
            reasons,
            ctx,
            signer: 0,
            store: None,
            store_choice: None,
            store_focus: Vec::new(),
            signer_focus: (0..2).map(|_| cx.focus_handle()).collect(),
            pfx_path: None,
            password: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("signDoc.password"));
                input.set_secure(true, cx);
                input
            }),
            reason: cx.new(|cx| TextInput::new(cx, t("signDoc.reason"))),
            location: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("signDoc.location"));
                if !default_location.is_empty() {
                    input.set_text(&default_location, cx);
                }
                input
            }),
            placement: if has_box { 4 } else { 0 },
            anchor: cx.new(|cx| TextInput::new(cx, t("signDoc.anchor"))),
            anchor_pos: 0,
            anchor_which: 0,
            recent_anchors: Vec::new(),
            anchor_focus: (0..MAX_RECENT_ANCHORS).map(|_| cx.focus_handle()).collect(),
            anchor_found: None,
            level: 0,
            certify: 0,
            seam_on: false,
            seam_path: None,
            seam_focus: cx.focus_handle(),
            seam_pick_focus: cx.focus_handle(),
            initials_on: false,
            initials_text: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("signDoc.initialsText"));
                input.set_text("KN", cx);
                input
            }),
            initials_focus: cx.focus_handle(),
            tsa_urls,
            error: None,
            pick_focus: cx.focus_handle(),
            add_field_focus: cx.focus_handle(),
            drag_box_focus: cx.focus_handle(),
            pending_field: None,
            fields: None,
            field_choice: 0,
            img_layout: 0,
            img_path: None,
            img_pick_focus: cx.focus_handle(),
            tpl_entries: Vec::new(),
            tpl_choice: 0,
            default_tpl_id: String::new(),
            cert_fingerprint: None,
            cert_summary: None,
            read_cert_focus: cx.focus_handle(),
            lib_vault: crate::sig_vault::Vault::new(
                crate::settings::user_data_dir().join("library"),
            ),
            lib: crate::sig_library::Library::load(
                crate::settings::user_data_dir().join("library"),
            ),
            lib_open: false,
            lib_password: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("lib.vault.password"));
                input.set_secure(true, cx);
                input
            }),
            lib_note: None,
            lib_toggle_focus: cx.focus_handle(),
            lib_unlock_focus: cx.focus_handle(),
            lib_row_focus: Vec::new(),
            img_label: None,
            img_temp: None,
            img_from_template: false,
            logo_temp: None,
            logo_unlock_focus: cx.focus_handle(),
            applied: false,
            date_format: 0,
            show_tz: false,
            tz_focus: cx.focus_handle(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        };
        me.load_templates(cx);
        if let Some(settings) = me.ctx.settings.clone() {
            me.recent_anchors = remembered_anchors_of(&settings.read(cx).value("signAnchors"));
        }
        me
    }

    /// Đọc các mẫu đã lưu ở Studio; có mẫu mặc định thì chọn sẵn và điền các lựa chọn từ mẫu đó.
    fn load_templates(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.ctx.settings.clone() else {
            return;
        };
        let (mut list, default_id) = {
            let panel = settings.read(cx);
            (panel.sign_templates(), panel.sign_template_default())
        };
        list.truncate(TEMPLATE_CHOICES);
        self.default_tpl_id = default_id.clone();
        self.tpl_entries = list;
        let idx = template_choice_for_cert(
            &self.tpl_entries,
            &self.default_tpl_id,
            self.cert_fingerprint.as_deref(),
        );
        if idx > 0 {
            self.choose_template(idx, cx);
        }
    }

    /// Chọn mẫu đã lưu (`choice` 0 là mặc định của lõi): điền lại cách đặt ảnh, ngày giờ và múi giờ từ mẫu.
    fn choose_template(&mut self, choice: usize, cx: &mut Context<Self>) {
        self.tpl_choice = choice.min(self.tpl_entries.len());
        if let Some(entry) = self
            .tpl_choice
            .checked_sub(1)
            .and_then(|i| self.tpl_entries.get(i))
        {
            let template = crate::template_studio_model::entry_template(entry);
            self.img_layout = layout_index_of(&template);
            self.date_format = date_index_of(&template);
            self.show_tz = template.get("showTimezone").and_then(Value::as_bool) == Some(true);
        }
        // Mẫu có ảnh trong thư viện: hiện tên ảnh đó, giải mã khi ký (trừ khi người dùng chọn ảnh khác).
        let image_ref = self.template_ref(Slot::Image);
        if image_ref.is_some() || self.img_from_template {
            self.drop_temp_image();
            self.img_path = None;
            self.img_label = image_ref.as_ref().map(|id| self.library_name(id));
            self.img_from_template = image_ref.is_some();
        }
        self.error = None;
        cx.notify();
    }

    /// Tên mục thư viện để hiển thị ("—" khi không còn).
    fn library_name(&self, id: &str) -> String {
        self.lib
            .items
            .iter()
            .find(|i| i.id == id)
            .map_or_else(|| "—".to_string(), |i| i.name.clone())
    }

    /// Mẫu đã lưu đang chọn (đã chuẩn hóa), nếu có.
    fn chosen_template(&self) -> Option<Value> {
        let entry = self
            .tpl_choice
            .checked_sub(1)
            .and_then(|i| self.tpl_entries.get(i))?;
        Some(crate::template_studio_model::entry_template(entry))
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_pfx(self.ctx.initial_dir.as_deref()) {
            self.pfx_path = Some(path.display().to_string());
            self.cert_fingerprint = None;
            self.cert_summary = None;
            self.error = None;
            cx.notify();
        }
    }

    /// Đọc chứng thư `.pfx`/`.p12` qua `sign.certInfo` để tự đổi sang mẫu gắn với chứng thư (R6.12).
    /// Giữ lại mật khẩu trong ô để người dùng có thể bấm Ký ngay sau khi đọc (xóa khi gửi ký hoặc đóng).
    fn read_pfx_cert(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.pfx_path.clone() else {
            return;
        };
        if self.runner.running {
            return;
        }
        let password = self.password.read(cx).text().to_string();
        self.error = None;
        let ctx = self.ctx.clone();
        let mut params = json!({"pfxPath": path});
        if !password.is_empty() {
            params["password"] = json!(password);
        }
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.certInfo",
            params,
            |me, outcome, cx| {
                match outcome {
                    Ok(ok) => {
                        let fp = ok
                            .data
                            .get("fingerprintSha256")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_lowercase);
                        let who = ok
                            .data
                            .pointer("/identity/personName")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                ok.data
                                    .get("subjectCommonName")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                            })
                            .unwrap_or_default()
                            .to_string();
                        me.cert_fingerprint = fp.clone();
                        me.cert_summary = (!who.is_empty()).then_some(who);
                        let idx = template_choice_for_cert(
                            &me.tpl_entries,
                            &me.default_tpl_id,
                            fp.as_deref(),
                        );
                        me.choose_template(idx, cx);
                    }
                    Err(JobFail::Cancelled) => {}
                    Err(JobFail::Failed(message)) => {
                        me.cert_fingerprint = None;
                        me.cert_summary = None;
                        me.error = Some(message);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Xóa file tạm chứa ảnh thư viện đã giải mã (nếu có).
    fn drop_temp_image(&mut self) {
        if let Some(path) = self.img_temp.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn drop_temp_logo(&mut self) {
        if let Some(path) = self.logo_temp.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Id mục thư viện của ô `slot` trong mẫu đang chọn, nếu có.
    fn template_ref(&self, slot: Slot) -> Option<String> {
        let entry = self
            .tpl_choice
            .checked_sub(1)
            .and_then(|i| self.tpl_entries.get(i))?;
        crate::template_studio_model::library_ref(entry, slot)
    }

    /// Ảnh của mẫu sẽ được dùng khi ký: có cách đặt ảnh, người dùng chưa chọn ảnh khác.
    fn uses_template_image(&self) -> bool {
        self.img_layout > 0 && self.img_path.is_none() && self.template_ref(Slot::Image).is_some()
    }

    /// Lần ký này cần mở thư viện để giải mã ảnh hoặc logo của mẫu.
    fn needs_library(&self) -> bool {
        self.placement != 0
            && (self.template_ref(Slot::Logo).is_some() || self.uses_template_image())
    }

    /// Giải mã ảnh (nếu dùng ảnh của mẫu) và logo của mẫu ra file tạm; thay file tạm cũ nếu có.
    fn materialize_template_slots(&mut self) -> Result<(), String> {
        if self.placement == 0 {
            return Ok(());
        }
        if self.uses_template_image()
            && let Some(id) = self.template_ref(Slot::Image)
        {
            let path = self.materialize(&id)?;
            self.drop_temp_image();
            self.img_path = Some(path.display().to_string());
            self.img_temp = Some(path);
        }
        self.drop_temp_logo();
        if let Some(id) = self.template_ref(Slot::Logo) {
            self.logo_temp = Some(self.materialize(&id)?);
        }
        Ok(())
    }

    /// Giải mã mục thư viện `id` ra file tạm mới cho lần ký này. `Err` là câu báo cho người dùng.
    fn materialize(&mut self, id: &str) -> Result<std::path::PathBuf, String> {
        self.lib = crate::sig_library::Library::load(self.lib.dir().to_path_buf());
        if !self.lib.items.iter().any(|i| i.id == id) {
            return Err(t("signDoc.logoMissing"));
        }
        if !self.lib_vault.is_unlocked() {
            return Err(t("signDoc.logoLocked"));
        }
        let png = self
            .lib
            .read(&self.lib_vault, id)
            .map_err(|_| t("lib.vault.error"))?;
        let path = picked_path();
        std::fs::write(&path, &png).map_err(|_| t("lib.vault.error"))?;
        Ok(path)
    }

    fn toggle_library(&mut self, cx: &mut Context<Self>) {
        self.lib_open = !self.lib_open;
        self.lib_note = None;
        if self.lib_open {
            self.lib = crate::sig_library::Library::load(self.lib.dir().to_path_buf());
            if !self.lib_vault.exists() {
                self.lib_note = Some(t("signDoc.libNone"));
            } else if self.lib.items.is_empty() && self.lib_vault.is_unlocked() {
                self.lib_note = Some(t("signDoc.libEmpty"));
            }
            self.lib_row_focus = self.lib.items.iter().map(|_| cx.focus_handle()).collect();
        }
        cx.notify();
    }

    fn unlock_library(&mut self, cx: &mut Context<Self>) {
        let password = self.lib_password.read(cx).text().to_string();
        match self.lib_vault.unlock(&password) {
            Ok(()) => {
                self.lib_password.update(cx, |i, cx| i.set_text("", cx));
                self.lib_note = self.lib.items.is_empty().then(|| t("signDoc.libEmpty"));
            }
            Err(crate::sig_vault::VaultError::WrongPassword) => {
                self.lib_note = Some(t("lib.vault.wrong"));
            }
            Err(_) => self.lib_note = Some(t("lib.vault.error")),
        }
        cx.notify();
    }

    /// Giải mã ảnh thư viện ra file tạm để lõi đọc khi ký; file bị xóa sau khi ký xong hoặc khi hủy.
    fn use_library_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.lib.items.get(index).cloned() else {
            return;
        };
        let png = match self.lib.read(&self.lib_vault, &item.id) {
            Ok(b) => b,
            Err(_) => {
                self.lib_note = Some(t("lib.vault.error"));
                cx.notify();
                return;
            }
        };
        let path = picked_path();
        if std::fs::write(&path, &png).is_err() {
            self.lib_note = Some(t("lib.vault.error"));
            cx.notify();
            return;
        }
        self.drop_temp_image();
        self.img_path = Some(path.display().to_string());
        self.img_temp = Some(path);
        self.img_label = Some(item.name);
        self.img_from_template = false;
        if self.img_layout == 0 {
            self.img_layout = 1;
        }
        self.lib_open = false;
        self.error = None;
        cx.notify();
    }

    fn pick_appearance_image(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_image(self.ctx.initial_dir.as_deref()) {
            self.drop_temp_image();
            self.img_label = None;
            self.img_from_template = false;
            self.img_path = Some(path.display().to_string());
            if self.img_layout == 0 {
                self.img_layout = 1;
            }
            self.error = None;
            cx.notify();
        }
    }

    fn pick_seam(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_image(self.ctx.initial_dir.as_deref()) {
            self.seam_path = Some(path.display().to_string());
            self.error = None;
            cx.notify();
        }
    }

    /// Các bước đóng dấu theo lựa chọn; `Err` là chuỗi báo lỗi cho người dùng.
    fn stamp_steps(&self, cx: &Context<Self>) -> Result<Vec<Value>, String> {
        let page = self.ctx.target_pages.first().copied().unwrap_or(0);
        let mut stamps = SignStamps::default();
        if self.seam_on {
            let Some(path) = self.seam_path.clone() else {
                return Err(t("signDoc.seamNeedsImage"));
            };
            stamps.seam = Some(SeamForm {
                path,
                ..SeamForm::default()
            });
        }
        if self.initials_on {
            stamps.initials = Some(InitialsForm {
                text: self.initials_text.read(cx).text().trim().to_string(),
                ..InitialsForm::default()
            });
        }
        stamp_steps_of(&stamps, page, self.ctx.page_count).map_err(|_| t("signDoc.stampBad"))
    }

    /// Đọc kho cá nhân của Windows (`sign.listStoreCertificates`); không đổi tài liệu.
    fn load_store(&mut self, cx: &mut Context<Self>) {
        if self.runner.running || self.store.is_some() {
            return;
        }
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.listStoreCertificates",
            json!({"store": "MY"}),
            |me, outcome, cx| {
                let rows = match outcome {
                    Ok(ok) => signable(&store_rows(&ok.data, crate::cert_manager::now_secs(), 0)),
                    Err(JobFail::Cancelled) => Vec::new(),
                    Err(JobFail::Failed(message)) => {
                        me.error = Some(message);
                        Vec::new()
                    }
                };
                me.store_focus = rows.iter().map(|_| cx.focus_handle()).collect();
                me.store_choice = (!rows.is_empty()).then_some(0);
                me.store = Some(rows);
                cx.notify();
            },
        );
    }

    fn set_signer(&mut self, index: usize, cx: &mut Context<Self>) {
        self.signer = index;
        self.error = None;
        if index == 1 {
            self.load_store(cx);
        }
        cx.notify();
    }

    fn can_run(&self) -> bool {
        if self.runner.running {
            return false;
        }
        match self.signer {
            1 => self.store_choice.is_some(),
            _ => self.pfx_path.is_some(),
        }
    }

    /// Mật khẩu chỉ nằm trong tham số của bước ký; ô nhập được xóa ngay khi gửi.
    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run() {
            return;
        }
        // Ảnh và logo của mẫu (R6.15, R6.16): giải mã từ thư viện ra file tạm ngay trước khi ký. Thư viện khóa
        // hoặc mục đã bị xóa thì báo, không ký lặng lẽ mà bỏ ảnh.
        if let Err(message) = self.materialize_template_slots() {
            self.error = Some(message);
            cx.notify();
            return;
        }
        let password = self.password.read(cx).text().to_string();
        let level = if self.level == 1 {
            SignLevel::BT
        } else {
            SignLevel::BB
        };
        let mut options = SignOptionsDraft {
            level,
            digest: DigestName::Sha256,
            tsa_urls: self.tsa_urls.clone(),
            reason: self.reason.read(cx).text().to_string(),
            location: self.location.read(cx).text().to_string(),
            contact: String::new(),
            certify: if self.ctx.signed {
                CertifyMode::None
            } else {
                CERTIFY.get(self.certify).map_or(CertifyMode::None, |c| c.0)
            },
            template: if self.placement == 0 {
                None
            } else {
                appearance_template(
                    self.chosen_template().as_ref(),
                    self.img_layout,
                    self.img_path.as_deref(),
                    self.date_format,
                    self.show_tz,
                )
            },
        };
        if self.placement != 0 && self.img_layout > 0 && self.img_path.is_none() {
            self.error = Some(t("signDoc.imageNeeded"));
            cx.notify();
            return;
        }
        let page = self.ctx.target_pages.first().copied().unwrap_or(0);
        let signer = if self.signer == 1 {
            let Some(row) = self
                .store
                .as_ref()
                .zip(self.store_choice)
                .and_then(|(rows, i)| rows.get(i))
            else {
                self.error = Some(t("signDoc.noCertError"));
                cx.notify();
                return;
            };
            SignerChoice::Store {
                thumbprint: row.thumbprint.clone(),
            }
        } else {
            let Some(pfx_path) = self.pfx_path.clone() else {
                self.error = Some(t("signDoc.noFileError"));
                cx.notify();
                return;
            };
            SignerChoice::Pfx {
                pfx_path,
                password: (!password.is_empty()).then_some(password),
            }
        };
        if self.placement != 0
            && let Some(path) = &self.logo_temp
        {
            options.template = Some(with_logo(
                options.template.take(),
                &path.display().to_string(),
            ));
        }
        match self.placement {
            1 => {
                let (w, h) = self
                    .ctx
                    .page_sizes
                    .get(page)
                    .copied()
                    .unwrap_or((595.0, 842.0));
                let placement = ResolvedPlacement {
                    page: page as u64,
                    rect: bottom_right_rect(w as f64, h as f64),
                    field_name: None,
                    displayed: true,
                };
                self.finish(&signer, &options, Some(&placement), cx);
            }
            4 => match self.ctx.placed_box {
                Some((page, rect)) => {
                    let placement = ResolvedPlacement {
                        page: page as u64,
                        rect,
                        field_name: None,
                        displayed: true,
                    };
                    self.finish(&signer, &options, Some(&placement), cx);
                }
                None => {
                    self.error = Some(t("signDoc.noBoxError"));
                    cx.notify();
                }
            },
            2 => self.resolve_anchor(signer, options, cx),
            3 => self.resolve_field(signer, options, cx),
            _ => self.finish(&signer, &options, None, cx),
        }
    }

    /// Dựng tham số ký và gửi; lỗi người dùng sửa được thì báo trong hộp thoại.
    fn finish(
        &mut self,
        signer: &SignerChoice,
        options: &SignOptionsDraft,
        placement: Option<&ResolvedPlacement>,
        cx: &mut Context<Self>,
    ) {
        let steps = match self.stamp_steps(cx) {
            Ok(steps) => steps,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        match build_sign_request(signer, options, placement)
            .map_err(|e| e == SignRequestError::NeedsTsa)
            .map(|request| with_stamps(request, steps))
        {
            Ok(Err(_)) => {
                self.error = Some(t("signDoc.stampStore"));
                cx.notify();
            }
            Ok(Ok(mut request)) => {
                if let Some(field) = self.pending_field.take() {
                    request.params["fieldName"] = field.into();
                }
                self.password.update(cx, |input, cx| input.set_text("", cx));
                if let Some(settings) = self.ctx.settings.clone() {
                    let reason = options.reason.clone();
                    let location = options.location.clone();
                    settings.update(cx, |panel, cx| {
                        panel.remember_sign_reason(&reason, cx);
                        panel.set_sign_default_location(&location, cx);
                    });
                }
                self.applied = true;
                cx.emit(ProcessEvent::ApplyRevision {
                    op_id: request.op_id,
                    params: request.params,
                });
            }
            Err(true) => {
                self.error = Some(t("signDoc.needsTsa"));
                cx.notify();
            }
            Err(false) => {
                self.error = Some(t("signDoc.noFileError"));
                cx.notify();
            }
        }
    }

    /// Tên ô trống đang chọn trong danh sách đã đọc; None khi chưa đọc hoặc không có ô trống.
    fn chosen_field(&self) -> Option<String> {
        let rows = self.fields.as_ref()?;
        empty_rows(rows)
            .get(self.field_choice)
            .map(|r| r.name.clone())
    }

    /// Đọc danh sách ô ký (`sign.listFields`, không đổi tài liệu) để chọn ô và hiện người ký.
    fn load_fields(&mut self, cx: &mut Context<Self>) {
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.listFields",
            json!({}),
            move |me, outcome, cx| match outcome {
                Ok(ok) => {
                    me.fields = Some(field_rows(&ok.data));
                    me.field_choice = 0;
                    cx.notify();
                }
                Err(JobFail::Cancelled) => {}
                Err(JobFail::Failed(message)) => {
                    me.error = Some(message);
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    /// Ký vào ô ký rỗng có sẵn: đọc lại `sign.listFields` lúc ký. Đã chọn ô thì chỉ ký vào đúng ô đó
    /// (ô vừa được ký hoặc không còn thì báo, không chuyển sang ô khác); chưa chọn thì lấy ô trống đầu
    /// tiên. Không có ô trống thì báo, không ký.
    fn resolve_field(
        &mut self,
        signer: SignerChoice,
        options: SignOptionsDraft,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        let wanted = self.chosen_field();
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.listFields",
            json!({}),
            move |me, outcome, cx| match outcome {
                Ok(ok) => {
                    let rows = field_rows(&ok.data);
                    match pick_field(&rows, wanted.as_deref()) {
                        Ok(name) => {
                            // Ô có sẵn: chỉ gửi tên ô, lõi tự lấy vị trí của ô.
                            me.pending_field = Some(name);
                            me.finish(&signer, &options, None, cx);
                        }
                        Err(problem) => {
                            me.error = Some(t(match problem {
                                PickError::NoneEmpty => "signDoc.noEmptyField",
                                PickError::Gone => "signDoc.fieldGone",
                            }));
                            me.fields = Some(rows);
                            me.field_choice = 0;
                            cx.notify();
                        }
                    }
                }
                Err(JobFail::Cancelled) => {}
                Err(JobFail::Failed(message)) => {
                    me.error = Some(message);
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    /// Thêm một ô ký trống vào trang đang xem để người khác ký sau (`sign.addField`, có hoàn tác). Ô
    /// mới đặt ở góc trái dưới; đã có ô ở đó thì xếp lên trên, không đè.
    fn add_empty_field(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let ctx = self.ctx.clone();
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.listFields",
            json!({}),
            move |me, outcome, cx| match outcome {
                Ok(ok) => me.emit_add_field(&field_rows(&ok.data), cx),
                Err(JobFail::Cancelled) => {}
                Err(JobFail::Failed(message)) => {
                    me.error = Some(message);
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    fn emit_add_field(&mut self, rows: &[FieldRow], cx: &mut Context<Self>) {
        let page = self.ctx.target_pages.first().copied().unwrap_or(0);
        let (w, h) = self
            .ctx
            .page_sizes
            .get(page)
            .copied()
            .unwrap_or((595.0, 842.0));
        let mut rect = bottom_right_rect(f64::from(w), f64::from(h));
        // Góc trái dưới, để không đè lên khung ký ở góc phải.
        let width = rect[2] - rect[0];
        rect[0] = MARGIN_PT;
        rect[2] = MARGIN_PT + width;
        let rect = stacked_rect(rect, page as u64, rows, f64::from(h));
        let mut params = json!({"page": page, "rect": rect});
        let label = self.reason.read(cx).text().trim().to_string();
        if !label.is_empty() {
            params["signerLabel"] = label.into();
        }
        self.applied = true;
        cx.emit(ProcessEvent::ApplyRevision {
            op_id: "sign.addField",
            params,
        });
    }

    /// Đặt theo chữ mốc: `sign.findAnchors` rồi `sign.placeFromAnchor` (không đổi tài liệu), lấy hộp
    /// đầu tiên làm vị trí ký. Không thấy chữ mốc thì báo, không ký.
    fn resolve_anchor(
        &mut self,
        signer: SignerChoice,
        options: SignOptionsDraft,
        cx: &mut Context<Self>,
    ) {
        let form = AnchorForm {
            text: self.anchor.read(cx).text().trim().to_string(),
            position: DIALOG_POSITIONS[self.anchor_pos.min(DIALOG_POSITIONS.len() - 1)].0,
            which_match: DIALOG_MATCHES[self.anchor_which.min(DIALOG_MATCHES.len() - 1)].0,
            ..AnchorForm::default()
        };
        if validate_anchor_form(&form).is_some() {
            self.error = Some(t("signDoc.anchorEmpty"));
            cx.notify();
            return;
        }
        self.error = None;
        let ctx = self.ctx.clone();
        let next_ctx = ctx.clone();
        let find = json!({"text": form.text, "ignoreDiacritics": form.ignore_diacritics});
        spawn_job(
            self,
            cx,
            |me| &mut me.runner,
            &ctx,
            "sign.findAnchors",
            find,
            move |me, outcome, cx| {
                let matches = match outcome {
                    Ok(ok) => {
                        me.anchor_found = Some(match_count(&ok.data));
                        pick_match(&ok.data, form.which_match)
                    }
                    Err(JobFail::Cancelled) => return,
                    Err(JobFail::Failed(message)) => {
                        me.error = Some(message);
                        cx.notify();
                        return;
                    }
                };
                let Some(found) = matches else {
                    me.error = Some(t("signDoc.anchorMissing"));
                    cx.notify();
                    return;
                };
                let params = place_from_anchor_params(&form, &[found]);
                spawn_job(
                    me,
                    cx,
                    |me| &mut me.runner,
                    &next_ctx,
                    "sign.placeFromAnchor",
                    params,
                    move |me, outcome, cx| match outcome {
                        Ok(ok) => match first_placement(&ok.data) {
                            Some(placement) => {
                                if let Some(settings) = me.ctx.settings.clone() {
                                    let text = form.text.clone();
                                    settings.update(cx, |panel, cx| {
                                        panel.remember_sign_anchor(&text, cx);
                                    });
                                }
                                me.finish(&signer, &options, Some(&placement), cx);
                            }
                            None => {
                                me.error = Some(t("signDoc.anchorOffPage"));
                                cx.notify();
                            }
                        },
                        Err(JobFail::Cancelled) => {}
                        Err(JobFail::Failed(message)) => {
                            me.error = Some(message);
                            cx.notify();
                        }
                    },
                );
            },
        );
        cx.notify();
    }
}

/// Hộp đầu tiên của `sign.placeFromAnchor`.
pub fn first_placement(data: &Value) -> Option<ResolvedPlacement> {
    let p = data.get("placements")?.as_array()?.first()?;
    Some(ResolvedPlacement {
        page: p.get("pageIndex")?.as_u64()?,
        rect: rect_of(p.get("rect")?)?,
        field_name: None,
        displayed: false,
    })
}

fn rect_of(v: &Value) -> Option<[f64; 4]> {
    let a = v.as_array()?;
    Some([
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
        a.get(3)?.as_f64()?,
    ])
}

impl SignDocDialog {
    /// Phần còn lại của "Dưới chữ mốc" (R6.20): nút chữ mốc gần đây, vị trí so với chữ mốc, khớp đầu
    /// hoặc cuối, và số chỗ tìm thấy ở lần ký trước nếu có.
    fn anchor_section(
        &self,
        dark: bool,
        colors: Colors,
        small: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let entity = cx.entity();
        let chips = div().flex().flex_row().flex_wrap().gap(px(6.)).children(
            self.recent_anchors
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    let entity = entity.clone();
                    let value = text.clone();
                    Button::new(
                        gpui::ElementId::NamedInteger("sign-anchor-chip".into(), i as u64),
                        self.anchor_focus[i].clone(),
                    )
                    .label(text.clone())
                    .size(Size::Sm)
                    .variant(chef_ui::button::Variant::Ghost)
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |me, cx| {
                            me.anchor.update(cx, |input, cx| input.set_text(&value, cx));
                            cx.notify();
                        });
                    })
                })
                .collect::<Vec<_>>(),
        );
        let pos_entity = entity.clone();
        let pos_options: Vec<SharedString> =
            DIALOG_POSITIONS.iter().map(|(_, k)| t(k).into()).collect();
        let which_entity = entity.clone();
        let which_options: Vec<SharedString> =
            DIALOG_MATCHES.iter().map(|(_, k)| t(k).into()).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(chips)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    .child(
                        div().flex_1().child(select_field(
                            t("signDoc.anchorPosition"),
                            Select::new(
                                "sign-anchor-pos",
                                t("signDoc.anchorPosition"),
                                pos_options,
                            )
                            .selected(self.anchor_pos)
                            .dark(dark)
                            .on_change(move |i, _, cx| {
                                pos_entity.update(cx, |me, cx| {
                                    me.anchor_pos = i;
                                    cx.notify();
                                });
                            }),
                            dark,
                        )),
                    )
                    .child(
                        div().flex_1().child(select_field(
                            t("signDoc.anchorWhich"),
                            Select::new(
                                "sign-anchor-which",
                                t("signDoc.anchorWhich"),
                                which_options,
                            )
                            .selected(self.anchor_which)
                            .dark(dark)
                            .on_change(move |i, _, cx| {
                                which_entity.update(cx, |me, cx| {
                                    me.anchor_which = i;
                                    cx.notify();
                                });
                            }),
                            dark,
                        )),
                    ),
            )
            .when_some(self.anchor_found.filter(|n| *n > 1), |d, n| {
                d.child(
                    div()
                        .id("sign-anchor-found")
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t_with("signDoc.anchorFound", &[("count", &n.to_string())])),
                )
            })
            .into_any_element()
    }

    /// Khối "Ô ký có sẵn" (R6.23): chọn ô trống sẽ ký vào và danh sách người ký của tài liệu (đã ký,
    /// chờ ký) theo thứ tự trong file.
    fn fields_section(
        &self,
        dark: bool,
        colors: Colors,
        small: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let note = |id: &'static str, text: String| {
            div()
                .id(id)
                .text_size(px(small))
                .text_color(rgba(colors.muted))
                .child(text)
        };
        let Some(rows) = self.fields.as_ref() else {
            return note("sign-fields-loading", t("signDoc.fieldsLoading")).into_any_element();
        };
        let page_word = t("signDoc.page");
        let empties = empty_rows(rows);
        let mut body = div().flex().flex_col().gap(px(6.));
        if empties.is_empty() {
            body = body.child(note("sign-fields-none", t("signDoc.noEmptyField")));
        } else {
            let options: Vec<SharedString> = empties
                .iter()
                .map(|r| crate::sig_multi::row_title(r, &page_word).into())
                .collect();
            let choice_entity = cx.entity();
            body = body.child(select_field(
                t("signDoc.field"),
                Select::new("sign-field", t("signDoc.field"), options)
                    .selected(self.field_choice.min(empties.len() - 1))
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        choice_entity.update(cx, |me, cx| {
                            me.field_choice = i;
                            cx.notify();
                        });
                    }),
                dark,
            ));
        }
        if !rows.is_empty() {
            let mut list = div()
                .id("sign-signers")
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_size(px(small))
                .child(
                    div()
                        .text_color(rgba(colors.muted))
                        .child(t("signDoc.signers")),
                );
            for (i, row) in rows.iter().enumerate() {
                let (mark, state) = if row.signed {
                    ("✓", t("signDoc.fieldSigned"))
                } else {
                    ("○", t("signDoc.fieldPending"))
                };
                list = list.child(
                    div()
                        .id(("sign-signer-row", i))
                        .flex()
                        .gap(px(6.))
                        .text_color(rgba(colors.text))
                        .child(format!("{}. {mark}", i + 1))
                        .child(crate::sig_multi::row_title(row, &page_word))
                        .child(div().text_color(rgba(colors.muted)).child(state)),
                );
            }
            body = body.child(list);
        }
        body.into_any_element()
    }

    /// Khối chọn ảnh từ thư viện: ẩn khi chưa mở; chưa mở khóa thì hỏi mật khẩu, mở rồi thì liệt kê mục.
    fn library_section(
        &self,
        entity: &Entity<Self>,
        dark: bool,
        colors: Colors,
        small: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if !self.lib_open || self.placement == 0 {
            return div().into_any_element();
        }
        let mut body = div().flex().flex_col().gap(px(6.));
        if !self.lib_vault.exists() {
            // Chưa có kho: chỉ báo (lib_note đã đặt).
        } else if !self.lib_vault.is_unlocked() {
            let unlock_entity = entity.clone();
            body = body.child(
                TextField::new(
                    "sign-lib-password",
                    t("lib.vault.password"),
                    self.lib_password.clone(),
                )
                .dark(dark),
            );
            body = body.child(
                div().flex().child(
                    Button::new("sign-lib-unlock", self.lib_unlock_focus.clone())
                        .label(t("lib.vault.unlock"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            unlock_entity.update(cx, |me, cx| me.unlock_library(cx));
                        }),
                ),
            );
        } else {
            for (i, item) in self.lib.items.iter().enumerate() {
                let Some(focus) = self.lib_row_focus.get(i) else {
                    continue;
                };
                let row_entity = entity.clone();
                body = body.child(
                    div().flex().child(
                        Button::new(("sign-lib-row", i as u32), focus.clone())
                            .label(format!("{} · {}", item.name, item.kind))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                row_entity.update(cx, |me, cx| me.use_library_item(i, cx));
                            }),
                    ),
                );
            }
        }
        if let Some(note) = &self.lib_note {
            body = body.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(note.clone()),
            );
        }
        let _ = cx;
        body.into_any_element()
    }
}

impl Render for SignDocDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let lib_section = self.library_section(&entity, dark, colors, small, cx);
        let add_field_entity = entity.clone();
        let pick_entity = entity.clone();
        let placement_entity = entity.clone();
        let drag_box_entity = entity.clone();
        let level_entity = entity.clone();
        let anchor_input = self.anchor.clone();
        let certify_entity = entity.clone();
        let certify_options: Vec<SharedString> =
            CERTIFY.iter().map(|(_, key)| t(key).into()).collect();
        let placement_options: Vec<SharedString> = [
            "signDoc.hidden",
            "signDoc.bottomRight",
            "signDoc.byAnchor",
            "signDoc.byField",
            "signDoc.byDrag",
        ]
        .iter()
        .map(|key| t(key).into())
        .collect();
        let level_options: Vec<SharedString> = ["signDoc.levelBB", "signDoc.levelBT"]
            .iter()
            .map(|key| t(key).into())
            .collect();

        let signer_entity = entity.clone();
        let signer_items = ["signDoc.signerFile", "signDoc.signerStore"]
            .iter()
            .enumerate()
            .map(|(i, key)| {
                ToggleItem::new(
                    ("sign-signer", i as u32),
                    self.signer_focus[i].clone(),
                    t(key),
                )
            })
            .collect::<Vec<_>>();
        let mut main = div().flex().flex_col().w_full().gap(px(12.)).child(
            ToggleGroup::new("sign-signer", t("signDoc.signer"), signer_items)
                .selected(self.signer)
                .dark(dark)
                .on_change(move |i, _, cx| {
                    signer_entity.update(cx, |me, cx| me.set_signer(i, cx));
                }),
        );
        if self.signer == 1 {
            match &self.store {
                None => {
                    main = main.child(div().text_size(px(small)).child(t("signDoc.storeLoading")));
                }
                Some(rows) if rows.is_empty() => {
                    main = main.child(div().text_size(px(small)).child(t("signDoc.storeNone")));
                }
                Some(rows) => {
                    let mut list = div().flex().flex_col().gap(px(4.));
                    for (index, row) in rows.iter().enumerate() {
                        let on = entity.clone();
                        list = list.child(
                            Button::new(
                                format!("sign-cert-{index}"),
                                self.store_focus[index].clone(),
                            )
                            .label(format!("{} · {} · {}", row.title, row.issuer, row.valid_to))
                            .variant(if self.store_choice == Some(index) {
                                chef_ui::button::Variant::Primary
                            } else {
                                chef_ui::button::Variant::Ghost
                            })
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                on.update(cx, |me, cx| {
                                    me.store_choice = Some(index);
                                    cx.notify();
                                });
                            }),
                        );
                    }
                    main = main.child(list);
                }
            }
        } else {
            let read_cert_entity = entity.clone();
            let cert_summary = self.cert_summary.clone();
            main = main
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            Button::new("sign-pick", self.pick_focus.clone())
                                .label(t("signDoc.pickPfx"))
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    pick_entity.update(cx, |me, cx| me.pick(cx));
                                }),
                        )
                        .child(
                            Button::new("sign-read-cert", self.read_cert_focus.clone())
                                .label(t("sign.signer.readCert"))
                                .size(Size::Sm)
                                .variant(chef_ui::button::Variant::Ghost)
                                .dark(dark)
                                .disabled(self.pfx_path.is_none() || self.runner.running)
                                .on_click(move |_, _, cx| {
                                    read_cert_entity.update(cx, |me, cx| me.read_pfx_cert(cx));
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(
                                    self.pfx_path
                                        .as_deref()
                                        .map_or_else(|| t("signDoc.noFile"), shown_name),
                                ),
                        ),
                )
                .child(
                    TextField::new(
                        "sign-password",
                        t("signDoc.password"),
                        self.password.clone(),
                    )
                    .dark(dark),
                )
                .when_some(cert_summary, |d, name| {
                    d.child(
                        div()
                            .id("sign-cert-summary")
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(t_with("tpl.usingCert", &[("name", &name)])),
                    )
                });
        }
        let reason_entity = cx.entity();
        let reason_chips = div().flex().flex_row().flex_wrap().gap(px(6.)).children(
            self.reasons
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    let entity = reason_entity.clone();
                    let value = text.clone();
                    Button::new(
                        gpui::ElementId::NamedInteger("sign-reason-chip".into(), i as u64),
                        self.reason_focus[i].clone(),
                    )
                    .label(text.clone())
                    .size(Size::Sm)
                    .variant(chef_ui::button::Variant::Ghost)
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |me, cx| {
                            me.reason.update(cx, |input, cx| input.set_text(&value, cx));
                            cx.notify();
                        });
                    })
                })
                .collect::<Vec<_>>(),
        );
        main = main
            .child(
                TextField::new("sign-reason", t("signDoc.reason"), self.reason.clone()).dark(dark),
            )
            .child(reason_chips)
            .child(
                TextField::new(
                    "sign-location",
                    t("signDoc.location"),
                    self.location.clone(),
                )
                .dark(dark),
            )
            .child(select_field(
                t("signDoc.placement"),
                Select::new("sign-placement", t("signDoc.placement"), placement_options)
                    .selected(self.placement)
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        placement_entity.update(cx, |me, cx| {
                            me.placement = i;
                            if i == 3 && me.fields.is_none() {
                                me.load_fields(cx);
                            }
                            cx.notify();
                        });
                    }),
                dark,
            ))
            .when(self.placement == 4, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("sign-drag-box", self.drag_box_focus.clone())
                                .label(t("signDoc.dragBox"))
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    drag_box_entity.update(cx, |_, cx| {
                                        cx.emit(ProcessEvent::PlaceSignBox);
                                    });
                                }),
                        )
                        .child(div().text_size(px(small)).child(match self.ctx.placed_box {
                            Some((page, _)) => {
                                t_with("signDoc.boxPlaced", &[("page", &(page + 1).to_string())])
                            }
                            None => t("signDoc.boxNone"),
                        })),
                )
            })
            .when(self.placement == 2, |d| {
                d.child(TextField::new("sign-anchor", t("signDoc.anchor"), anchor_input).dark(dark))
                    .child(self.anchor_section(dark, colors, small, cx))
            })
            .when(self.placement == 3, |d| {
                d.child(self.fields_section(dark, colors, small, cx))
            })
            .child(
                div().flex().child(
                    Button::new("sign-add-field", self.add_field_focus.clone())
                        .label(t("signDoc.addField"))
                        .size(Size::Sm)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            add_field_entity.update(cx, |me, cx| me.add_empty_field(cx));
                        }),
                ),
            )
            .when(self.placement != 0 && !self.tpl_entries.is_empty(), |d| {
                let tpl_entity = cx.entity();
                let mut options: Vec<SharedString> = vec![t("signDoc.tplNone").into()];
                for entry in &self.tpl_entries {
                    options.push(crate::template_studio_model::entry_name(entry).into());
                }
                d.child(select_field(
                    t("signDoc.tpl"),
                    Select::new("sign-tpl", t("signDoc.tpl"), options)
                        .selected(self.tpl_choice)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            tpl_entity.update(cx, |me, cx| me.choose_template(i, cx));
                        }),
                    dark,
                ))
            })
            .when(self.needs_library(), |d| {
                let mut block = div().flex().flex_col().gap(px(6.));
                if let Some(id) = self.template_ref(Slot::Logo) {
                    let name = self.library_name(&id);
                    block = block.child(
                        div()
                            .id("sign-logo-info")
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(t_with("signDoc.logoOf", &[("name", &name)])),
                    );
                }
                // Ô mật khẩu dùng chung với khối thư viện ảnh; khối đó đang hiện thì không vẽ lại ở đây.
                let lib_shown = self.lib_open && self.img_layout > 0;
                if self.lib_vault.exists() && !self.lib_vault.is_unlocked() && !lib_shown {
                    let unlock_entity = cx.entity();
                    block = block
                        .child(
                            TextField::new(
                                "sign-logo-password",
                                t("lib.vault.password"),
                                self.lib_password.clone(),
                            )
                            .dark(dark),
                        )
                        .child(
                            div().flex().child(
                                Button::new("sign-logo-unlock", self.logo_unlock_focus.clone())
                                    .label(t("lib.vault.unlock"))
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        unlock_entity.update(cx, |me, cx| {
                                            me.unlock_library(cx);
                                            if me.lib_vault.is_unlocked() {
                                                me.error = None;
                                            }
                                        });
                                    }),
                            ),
                        );
                    if let Some(note) = self.lib_note.clone().filter(|_| !self.lib_open) {
                        block = block.child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(note),
                        );
                    }
                }
                d.child(block)
            })
            .when(self.placement != 0, |d| {
                let layout_entity = cx.entity();
                let pick_entity = cx.entity();
                let lib_toggle_entity = cx.entity();
                let img_options: Vec<SharedString> =
                    IMAGE_LAYOUTS.iter().map(|(_, key)| t(key).into()).collect();
                d.child(select_field(
                    t("signDoc.image"),
                    Select::new("sign-image", t("signDoc.image"), img_options)
                        .selected(self.img_layout)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            layout_entity.update(cx, |me, cx| {
                                me.img_layout = i;
                                cx.notify();
                            });
                        }),
                    dark,
                ))
                .child({
                    let date_entity = cx.entity();
                    let date_options: Vec<SharedString> =
                        DATE_FORMATS.iter().map(|(_, key)| t(key).into()).collect();
                    select_field(
                        t("signDoc.dateFormat"),
                        Select::new("sign-date", t("signDoc.dateFormat"), date_options)
                            .selected(self.date_format)
                            .dark(dark)
                            .on_change(move |i, _, cx| {
                                date_entity.update(cx, |me, cx| {
                                    me.date_format = i;
                                    cx.notify();
                                });
                            }),
                        dark,
                    )
                })
                .child({
                    let tz_entity = cx.entity();
                    Checkbox::new(
                        "sign-tz",
                        self.tz_focus.clone(),
                        t("signDoc.showTimezone"),
                        if self.show_tz {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        },
                    )
                    .dark(dark)
                    .on_change(move |state, _, cx| {
                        let on = *state == CheckState::Checked;
                        tz_entity.update(cx, |me, cx| {
                            me.show_tz = on;
                            cx.notify();
                        });
                    })
                })
                .when(self.img_layout > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                Button::new("sign-image-pick", self.img_pick_focus.clone())
                                    .label(t("signDoc.imagePick"))
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        pick_entity
                                            .update(cx, |me, cx| me.pick_appearance_image(cx));
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(small))
                                    .text_color(rgba(colors.muted))
                                    .child(
                                        self.img_label
                                            .clone()
                                            .or_else(|| self.img_path.as_deref().map(shown_name))
                                            .unwrap_or_else(|| t("signDoc.noImage")),
                                    ),
                            )
                            .child(
                                Button::new("sign-image-lib", self.lib_toggle_focus.clone())
                                    .label(t("signDoc.libPick"))
                                    .size(Size::Sm)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        lib_toggle_entity
                                            .update(cx, |me, cx| me.toggle_library(cx));
                                    }),
                            ),
                    )
                    .child(lib_section)
                })
            })
            .child(select_field(
                t("signDoc.level"),
                Select::new("sign-level", t("signDoc.level"), level_options)
                    .selected(self.level)
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        level_entity.update(cx, |me, cx| {
                            me.level = i;
                            me.error = None;
                            cx.notify();
                        });
                    }),
                dark,
            ))
            .when(!self.ctx.signed, |d| {
                d.child(select_field(
                    t("sign.certify.title"),
                    Select::new("sign-certify", t("sign.certify.title"), certify_options)
                        .selected(self.certify)
                        .dark(dark)
                        .on_change(move |i, _, cx| {
                            certify_entity.update(cx, |me, cx| {
                                me.certify = i;
                                cx.notify();
                            });
                        }),
                    dark,
                ))
            })
            .when(self.ctx.signed, |d| {
                chef_ui::a11y::register(chef_ui::a11y::Registered {
                    id: "sign-certify-blocked".into(),
                    role: "status",
                    name: t("sign.certify.alreadySigned"),
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: None,
                    value: None,
                    bounds: None,
                });
                d.child(
                    div()
                        .id("sign-certify-blocked")
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("sign.certify.alreadySigned")),
                )
            })
            .when(self.certify != 0 && !self.ctx.signed, |d| {
                d.child(
                    div()
                        .text_size(px(small))
                        .text_color(rgba(colors.muted))
                        .child(t("sign.certify.warning")),
                )
            });
        let seam_entity = entity.clone();
        let seam_pick_entity = entity.clone();
        let initials_entity = entity.clone();
        let initials_input = self.initials_text.clone();
        main = main
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.muted))
                    .child(t("signDoc.stampSection")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Checkbox::new(
                            "sign-seam",
                            self.seam_focus.clone(),
                            t("signDoc.seam"),
                            if self.seam_on {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                        )
                        .dark(dark)
                        .on_change(move |state, _, cx| {
                            let on = *state == CheckState::Checked;
                            seam_entity.update(cx, |me, cx| {
                                me.seam_on = on;
                                me.error = None;
                                cx.notify();
                            });
                        }),
                    )
                    .when(self.seam_on, |d| {
                        d.child(
                            Button::new("sign-seam-pick", self.seam_pick_focus.clone())
                                .label(t("signDoc.seamPick"))
                                .size(Size::Sm)
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    seam_pick_entity.update(cx, |me, cx| me.pick_seam(cx));
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(small))
                                .text_color(rgba(colors.muted))
                                .child(
                                    self.seam_path
                                        .clone()
                                        .unwrap_or_else(|| t("signDoc.noImage")),
                                ),
                        )
                    }),
            )
            .child(
                Checkbox::new(
                    "sign-initials",
                    self.initials_focus.clone(),
                    t("signDoc.initials"),
                    if self.initials_on {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                )
                .dark(dark)
                .on_change(move |state, _, cx| {
                    let on = *state == CheckState::Checked;
                    initials_entity.update(cx, |me, cx| {
                        me.initials_on = on;
                        me.error = None;
                        cx.notify();
                    });
                }),
            )
            .when(self.initials_on, |d| {
                d.child(
                    TextField::new(
                        "sign-initials-text",
                        t("signDoc.initialsText"),
                        initials_input,
                    )
                    .dark(dark),
                )
            });
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        let mut order: Vec<FocusHandle> = self.signer_focus.clone();
        if self.signer == 1 {
            order.extend(self.store_focus.iter().cloned());
        } else {
            order.push(self.pick_focus.clone());
            order.push(self.read_cert_focus.clone());
            order.push(self.password.read(cx).focus_handle(cx));
        }
        order.push(self.reason.read(cx).focus_handle(cx));
        order.extend(self.reason_focus.iter().take(self.reasons.len()).cloned());
        order.push(self.location.read(cx).focus_handle(cx));
        order.push(select::trigger_focus("sign-placement", window, cx));
        if self.placement == 4 {
            order.push(self.drag_box_focus.clone());
        }
        order.push(self.add_field_focus.clone());
        if self.placement == 2 {
            order.push(self.anchor.read(cx).focus_handle(cx));
            order.extend(
                self.anchor_focus
                    .iter()
                    .take(self.recent_anchors.len())
                    .cloned(),
            );
            order.push(select::trigger_focus("sign-anchor-pos", window, cx));
            order.push(select::trigger_focus("sign-anchor-which", window, cx));
        }
        if self.placement == 3
            && self
                .fields
                .as_ref()
                .is_some_and(|r| r.iter().any(|f| !f.signed))
        {
            order.push(select::trigger_focus("sign-field", window, cx));
        }
        if self.placement != 0 {
            if !self.tpl_entries.is_empty() {
                order.push(select::trigger_focus("sign-tpl", window, cx));
            }
            if self.needs_library()
                && self.lib_vault.exists()
                && !self.lib_vault.is_unlocked()
                && !(self.lib_open && self.img_layout > 0)
            {
                order.push(self.lib_password.read(cx).focus_handle(cx));
                order.push(self.logo_unlock_focus.clone());
            }
            order.push(select::trigger_focus("sign-image", window, cx));
            order.push(select::trigger_focus("sign-date", window, cx));
            if self.lib_open {
                if self.lib_vault.is_unlocked() {
                    order.extend(self.lib_row_focus.iter().cloned());
                } else if self.lib_vault.exists() {
                    order.push(self.lib_password.read(cx).focus_handle(cx));
                    order.push(self.lib_unlock_focus.clone());
                }
            }
            order.push(self.tz_focus.clone());
            if self.img_layout > 0 {
                order.push(self.img_pick_focus.clone());
            }
        }
        order.push(select::trigger_focus("sign-level", window, cx));
        if !self.ctx.signed {
            order.push(select::trigger_focus("sign-certify", window, cx));
        }
        order.push(self.seam_focus.clone());
        if self.seam_on {
            order.push(self.seam_pick_focus.clone());
        }
        order.push(self.initials_focus.clone());
        if self.initials_on {
            order.push(self.initials_text.read(cx).focus_handle(cx));
        }
        let dialog = TaskDialog::new("sign-dialog", t("sign.doc.title"), dark)
            .icon("icons/file-signature.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t_with(
                "signDoc.description",
                &[("name", &self.ctx.file_name)],
            ))
            .child(main)
            .run_label(t("signDoc.sign"))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại ký. Chỉ `Custom::SignDoc` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::SignDoc {
        return None;
    }
    let tsa_urls = ctx
        .settings
        .as_ref()
        .map(|s| tsa_urls_of(&s.read(cx).value("tsaUrls")))
        .unwrap_or_default();
    let remembered = ctx
        .settings
        .as_ref()
        .map(|s| remembered_reasons_of(&s.read(cx).value("signReasons")))
        .unwrap_or_default();
    let presets: Vec<String> = PRESET_REASON_KEYS
        .iter()
        .map(|k| t(k).to_string())
        .collect();
    let reasons = reason_choices(&remembered, &presets);
    let default_location = ctx
        .settings
        .as_ref()
        .map(|s| s.read(cx).sign_default_location())
        .unwrap_or_default();
    custom_dialogs::mount(window, cx, |cx| {
        SignDocDialog::new(ctx, tsa_urls, reasons, default_location, return_to, cx)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn dragged_box_flips_to_pdf_space_and_rejects_tiny_boxes() {
        // Trang cao 800 pt; khung kéo từ (100, 50) tới (300, 130) theo gốc trên trái.
        let rect = super::dragged_user_rect([100.0, 50.0, 300.0, 130.0], 800.0).unwrap();
        assert_eq!(rect, [100.0, 670.0, 300.0, 750.0]);
        assert!(super::dragged_user_rect([10.0, 10.0, 20.0, 80.0], 800.0).is_none());
        assert!(super::dragged_user_rect([f32::NAN, 0.0, 50.0, 50.0], 800.0).is_none());
        assert!(super::dragged_user_rect([0.0, 0.0, 50.0, 50.0], 0.0).is_none());
        // Khung kéo ra ngoài mép trái/dưới thì kẹp vào trang.
        let clamped = super::dragged_user_rect([-5.0, 700.0, 60.0, 820.0], 800.0).unwrap();
        assert_eq!((clamped[0], clamped[1]), (0.0, 0.0));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn shown_name_drops_the_folder() {
        assert_eq!(shown_name(r"C:\x\y\a.pfx"), "a.pfx");
        assert_eq!(shown_name("a.png"), "a.png");
    }

    #[test]
    fn discard_only_removes_our_own_temp_pick() {
        let ours = std::env::temp_dir().join(format!("{PICKED_PREFIX}unit-test.png"));
        let users = std::env::temp_dir().join("chef-unit-user-image.png");
        std::fs::write(&ours, b"x").unwrap();
        std::fs::write(&users, b"x").unwrap();
        for path in [&ours, &users] {
            discard_picked_image(
                &json!({"template": {"image": {"path": path.display().to_string()}}}),
            );
        }
        assert!(!ours.exists(), "file tạm của ta bị xóa");
        assert!(users.exists(), "file khác không bị xóa");
        let _ = std::fs::remove_file(&users);
        discard_picked_image(&json!({}));
    }

    #[test]
    fn appearance_template_only_carries_non_default_choices() {
        assert_eq!(appearance_template(None, 0, Some("a.png"), 0, false), None);
        assert_eq!(appearance_template(None, 1, None, 0, false), None);
        assert_eq!(appearance_template(None, 1, Some("  "), 0, false), None);
        assert_eq!(appearance_template(None, 9, Some("a.png"), 9, false), None);
        assert_eq!(
            appearance_template(None, 2, Some(r"C:\x\a.png"), 0, false),
            Some(json!({"layout": "image-right", "image": {"path": r"C:\x\a.png"}}))
        );
        assert_eq!(
            appearance_template(None, 3, Some("a.png"), 0, false).unwrap()["layout"],
            "image-background"
        );
        // Chỉ đổi ngày giờ: không có ảnh trong mẫu.
        assert_eq!(
            appearance_template(None, 0, None, 2, true),
            Some(json!({"dateFormat": "'Ngày' dd 'tháng' MM 'năm' yyyy", "showTimezone": true}))
        );
        assert_eq!(
            appearance_template(None, 0, None, 1, false),
            Some(json!({"dateFormat": "dd/MM/yyyy"}))
        );
        assert_eq!(
            DATE_FORMATS[0].0, "dd/MM/yyyy HH:mm:ss",
            "mặc định khớp lõi"
        );
    }

    #[test]
    fn the_template_logo_is_attached_and_cleaned_up_with_the_image() {
        let base = appearance_template(
            Some(&json!({"name": "A", "logo": {"path": "cu.png"}})),
            0,
            None,
            0,
            false,
        );
        assert!(
            base.as_ref().unwrap().get("logo").is_none(),
            "đường dẫn cũ bị bỏ"
        );
        let t = with_logo(base, "/tmp/logo.png");
        assert_eq!(
            t["logo"],
            json!({"path": "/tmp/logo.png", "fit": "contain", "opacity": 1})
        );
        assert_eq!(t["layout"], "text-only");
        assert_eq!(with_logo(None, "x.png")["logo"]["path"], "x.png");

        let tmp = std::env::temp_dir();
        let logo = tmp.join(format!("{PICKED_PREFIX}unit-logo.png"));
        let image = tmp.join(format!("{PICKED_PREFIX}unit-image.png"));
        let users = tmp.join("chef-unit-user-logo.png");
        for p in [&logo, &image, &users] {
            std::fs::write(p, b"x").unwrap();
        }
        let params = json!({"template": {
            "image": {"path": image.display().to_string()},
            "logo": {"path": logo.display().to_string()}
        }});
        assert_eq!(picked_files(&params).len(), 2);
        discard_picked_image(&params);
        assert!(
            !logo.exists() && !image.exists(),
            "cả logo và ảnh tạm đều bị xóa"
        );
        discard_picked_image(&json!({"template": {"logo": {"path": users.display().to_string()}}}));
        assert!(users.exists(), "file của người dùng không bị xóa");
        let _ = std::fs::remove_file(&users);
    }

    #[test]
    fn a_saved_template_is_the_base_and_dialog_choices_win() {
        let saved = json!({
            "name": "Mẫu A", "layout": "image-left", "bold": true, "fontSize": 10,
            "dateFormat": "dd/MM/yyyy", "showTimezone": true,
            "lines": [{"source": "signerName", "enabled": true}],
            "image": {"path": "cu.png"}
        });
        // Giữ chữ đậm, cỡ chữ, dòng; ảnh cũ bị bỏ, ảnh của hộp thoại thay vào.
        let t = appearance_template(Some(&saved), 1, Some("moi.png"), 1, true).unwrap();
        assert_eq!(t["bold"], true);
        assert_eq!(t["fontSize"], 10);
        assert_eq!(t["layout"], "image-left");
        assert_eq!(t["image"]["path"], "moi.png");
        assert_eq!(t["dateFormat"], "dd/MM/yyyy");
        // Không có ảnh thì về chỉ chữ, và bỏ múi giờ khi hộp thoại bỏ chọn.
        let t = appearance_template(Some(&saved), 0, None, 0, false).unwrap();
        assert_eq!(t["layout"], "text-only");
        assert!(t.get("image").is_none());
        assert_eq!(t["showTimezone"], false);
        assert_eq!(layout_index_of(&saved), 1);
        assert_eq!(date_index_of(&saved), 1);
        assert_eq!(date_index_of(&json!({"dateFormat": "yyyy"})), 0);
    }

    #[test]
    fn remembered_reasons_skip_blank_duplicate_and_cap() {
        let v = json!([" A ", "", "A", 5, "B", "C", "D", "E", "F"]);
        assert_eq!(remembered_reasons_of(&v), ["A", "B", "C", "D", "E"]);
        assert!(remembered_reasons_of(&json!(null)).is_empty());
    }

    #[test]
    fn remember_reason_moves_to_front_and_caps() {
        let old: Vec<String> = ["B", "C", "D", "E", "F"].map(String::from).to_vec();
        assert_eq!(
            remember_reason(&old, "  D ").unwrap(),
            ["D", "B", "C", "E", "F"]
        );
        assert_eq!(
            remember_reason(&old, "Mới").unwrap(),
            ["Mới", "B", "C", "D", "E"]
        );
        assert_eq!(remember_reason(&old, "   "), None);
        let long = "x".repeat(500);
        assert_eq!(remember_reason(&[], &long).unwrap()[0].chars().count(), 200);
    }

    #[test]
    fn reason_choices_put_remembered_first_without_duplicates() {
        let remembered = vec!["Của tôi".to_string(), "Duyệt".to_string()];
        let presets: Vec<String> = ["Duyệt", "Tác giả", "Đồng ý"].map(String::from).to_vec();
        assert_eq!(
            reason_choices(&remembered, &presets),
            ["Của tôi", "Duyệt", "Tác giả", "Đồng ý"]
        );
        let many: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        assert_eq!(reason_choices(&many, &[]).len(), REASON_CHIPS);
    }

    #[test]
    fn rect_sits_in_the_bottom_right_corner_of_a4() {
        let r = bottom_right_rect(595.0, 842.0);
        assert!((r[2] - 559.0).abs() < 1e-9);
        assert!((r[1] - 36.0).abs() < 1e-9);
        assert!((r[2] - r[0] - BOX_W_PT).abs() < 1e-9);
        assert!((r[3] - r[1] - BOX_H_PT).abs() < 1e-9);
    }

    #[test]
    fn rect_stays_inside_a_tiny_page() {
        let r = bottom_right_rect(100.0, 60.0);
        assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= 100.0 && r[3] <= 60.0);
        assert!(r[2] > r[0] && r[3] > r[1]);
    }

    #[test]
    fn tsa_urls_skip_blank_and_non_string_entries() {
        let v = json!([" https://tsa.example/ts ", "", 5, "http://b/ts"]);
        assert_eq!(
            tsa_urls_of(&v),
            vec!["https://tsa.example/ts".to_string(), "http://b/ts".into()]
        );
        assert!(tsa_urls_of(&json!(null)).is_empty());
    }

    #[test]
    fn pfx_request_has_level_placement_and_no_blank_fields() {
        let options = SignOptionsDraft {
            level: SignLevel::BB,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: " Duyệt ".into(),
            location: "  ".into(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let placement = ResolvedPlacement {
            page: 1,
            rect: bottom_right_rect(595.0, 842.0),
            field_name: None,
            displayed: false,
        };
        let signer = SignerChoice::Pfx {
            pfx_path: "C:/a.pfx".into(),
            password: Some("pw".into()),
        };
        let request = build_sign_request(&signer, &options, Some(&placement)).unwrap();
        assert_eq!(request.op_id, "sign.pades");
        assert_eq!(request.params["level"], "B-B");
        assert_eq!(request.params["reason"], "Duyệt");
        assert!(request.params.get("location").is_none());
        assert_eq!(request.params["page"], 1);
        let hidden = build_sign_request(&signer, &options, None).unwrap();
        assert!(hidden.params.get("rect").is_none());
    }

    #[test]
    fn timestamp_level_without_tsa_is_refused() {
        let options = SignOptionsDraft {
            level: SignLevel::BT,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: String::new(),
            location: String::new(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let signer = SignerChoice::Pfx {
            pfx_path: "a.pfx".into(),
            password: None,
        };
        assert_eq!(
            build_sign_request(&signer, &options, None),
            Err(SignRequestError::NeedsTsa)
        );
    }

    fn store_row(thumb: &str, key: bool, expiry: Expiry) -> StoreRow {
        StoreRow {
            title: "A".into(),
            issuer: "B".into(),
            valid_to: "01/01/2030".into(),
            expiry,
            days_left: Some(100),
            has_private_key: key,
            thumbprint: thumb.into(),
        }
    }

    #[test]
    fn anchor_results_are_read_from_the_core_payload() {
        let found = json!({"matches": [{"pageIndex": 2, "rect": [10.0, 20.0, 110.0, 40.0]}]});
        assert_eq!(
            pick_match(&found, crate::sign_anchor::WhichMatch::First),
            Some((2, [10.0, 20.0, 110.0, 40.0]))
        );
        assert_eq!(
            pick_match(
                &json!({"matches": []}),
                crate::sign_anchor::WhichMatch::First
            ),
            None
        );
        let placed = json!({"placements": [{"pageIndex": 2, "rect": [5.0, 6.0, 7.0, 8.0], "anchorIndex": 0}]});
        let p = first_placement(&placed).unwrap();
        assert_eq!((p.page, p.rect), (2, [5.0, 6.0, 7.0, 8.0]));
        assert!(first_placement(&json!({"placements": []})).is_none());
    }

    #[test]
    fn only_certificates_that_can_sign_are_offered() {
        let good = "A".repeat(40);
        let rows = vec![
            store_row(&good, true, Expiry::None),
            store_row(&good, false, Expiry::None),
            store_row(&good, true, Expiry::Expired),
            store_row("short", true, Expiry::None),
            store_row(&good, true, Expiry::Soon),
        ];
        let list = signable(&rows);
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|r| r.has_private_key));
    }

    #[test]
    fn store_request_uses_the_thumbprint_op() {
        let options = SignOptionsDraft {
            level: SignLevel::BB,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: String::new(),
            location: String::new(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let signer = SignerChoice::Store {
            thumbprint: "a".repeat(40),
        };
        let request = build_sign_request(&signer, &options, None).unwrap();
        assert_eq!(request.op_id, "sign.padesStore");
        assert_eq!(request.params["thumbprint"], "a".repeat(40));
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "sign.doc.title",
            "signDoc.description",
            "signDoc.pickPfx",
            "signDoc.noFile",
            "signDoc.password",
            "signDoc.reason",
            "signDoc.reasonAgree",
            "signDoc.reasonAuthor",
            "signDoc.reasonApprove",
            "signDoc.location",
            "signDoc.placement",
            "signDoc.hidden",
            "signDoc.bottomRight",
            "signDoc.level",
            "signDoc.levelBB",
            "signDoc.levelBT",
            "signDoc.needsTsa",
            "signDoc.noFileError",
            "signDoc.image",
            "signDoc.imageNone",
            "signDoc.imageLeft",
            "signDoc.imageRight",
            "signDoc.imageBackground",
            "signDoc.imagePick",
            "signDoc.imageNeeded",
            "signDoc.byField",
            "signDoc.addField",
            "signDoc.noEmptyField",
            "signDoc.field",
            "signDoc.fieldGone",
            "signDoc.fieldsLoading",
            "signDoc.signers",
            "signDoc.fieldSigned",
            "signDoc.fieldPending",
            "signDoc.page",
            "signDoc.tpl",
            "signDoc.tplNone",
            "signDoc.libPick",
            "signDoc.libNone",
            "signDoc.libEmpty",
            "lib.vault.password",
            "lib.vault.unlock",
            "lib.vault.wrong",
            "lib.vault.error",
            "signDoc.dateFormat",
            "signDoc.dateDefault",
            "signDoc.dateShort",
            "signDoc.dateWords",
            "signDoc.dateIso",
            "signDoc.showTimezone",
            "signDoc.sign",
            "signDoc.signer",
            "signDoc.signerFile",
            "signDoc.signerStore",
            "signDoc.storeLoading",
            "signDoc.storeNone",
            "signDoc.noCertError",
            "signDoc.byAnchor",
            "signDoc.anchor",
            "signDoc.anchorEmpty",
            "signDoc.anchorMissing",
            "signDoc.anchorOffPage",
            "signDoc.anchorPosition",
            "signDoc.anchorBelow",
            "signDoc.anchorAbove",
            "signDoc.anchorRight",
            "signDoc.anchorLeft",
            "signDoc.anchorWhich",
            "signDoc.anchorFirst",
            "signDoc.anchorLast",
            "signDoc.anchorFound",
            "signDoc.stampSection",
            "signDoc.seam",
            "signDoc.seamPick",
            "signDoc.noImage",
            "signDoc.seamNeedsImage",
            "signDoc.initials",
            "signDoc.initialsText",
            "signDoc.stampBad",
            "signDoc.stampStore",
            "sign.certify.title",
            "sign.certify.none",
            "sign.certify.noChanges",
            "sign.certify.formFill",
            "sign.certify.annotate",
            "sign.certify.warning",
            "sign.certify.alreadySigned",
            "sign.signer.readCert",
            "tpl.usingCert",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn template_choice_for_cert_switches_without_mixing() {
        let entries = vec![
            json!({"id": "t1", "name": "Mau A", "certFingerprint": "aaaa"}),
            json!({"id": "t2", "name": "Mau B", "certFingerprint": "bbbb"}),
            json!({"id": "t3", "name": "Mau Chung"}),
        ];
        assert_eq!(template_choice_for_cert(&entries, "t3", Some("AAAA")), 1);
        assert_eq!(template_choice_for_cert(&entries, "t3", Some("bbbb")), 2);
        assert_eq!(template_choice_for_cert(&entries, "t3", Some("cccc")), 3);
        assert_eq!(template_choice_for_cert(&entries, "", Some("cccc")), 0);
        assert_eq!(template_choice_for_cert(&entries, "t3", None), 3);
    }

    #[test]
    fn all_four_date_formats_format_expected_strings() {
        use crate::sign_template_model::{DateParts, format_date_pattern};
        let d = DateParts {
            year: 2026,
            month: 10,
            day: 31,
            hour: 8,
            minute: 2,
            second: 3,
            offset_min: 420,
        };
        let plain: Vec<String> = DATE_FORMATS
            .iter()
            .map(|(p, _)| format_date_pattern(&d, p, false))
            .collect();
        assert_eq!(
            plain,
            [
                "31/10/2026 08:02:03",
                "31/10/2026",
                "Ngày 31 tháng 10 năm 2026",
                "2026-10-31 08:02",
            ]
        );
        let with_tz: Vec<String> = DATE_FORMATS
            .iter()
            .map(|(p, _)| format_date_pattern(&d, p, true))
            .collect();
        assert!(with_tz.iter().all(|s| s.ends_with(" (UTC+07:00)")));
    }
}
