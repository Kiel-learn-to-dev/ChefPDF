//! Viewer PDF trong GPUI (TASKS_RUST R1.30, R1.32–R1.34, R2.24).
//!
//! Trang được render trên luồng pdfium (chef_pdf::render). UI giữ một cache LRU theo MB, chỉ
//! yêu cầu ảnh full-scale cho trang nhìn thấy và một trang mỗi bên, và giải phóng ảnh (texture GPU)
//! của trang đã bỏ bằng `Window::drop_image`. Tìm kiếm quét chữ từng trang trong nền (find.rs).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chef_pdf::form_fill::{DocFormInfo, FormWidget, PageWidgets, WidgetKind};
use chef_pdf::render::{Bookmark, DocId, Job, PageImage, RenderHandle, Reply};
use chef_pdf::search;
use chef_pdf::text::{CharBox, PageText, char_at};
use chef_rpc::{CallError, Supervisor};
use chef_ui::a11y::{self, Registered};
use chef_ui::button::{Button, FocusNext, FocusPrev, Size as ButtonSize, Variant};
use chef_ui::choice::{RadioGroup, RadioItem, tab_stop_index};
use chef_ui::dialog::{Dialog, Width, shadow_lg};
use chef_ui::form::{CheckState, Checkbox, TextField};
use chef_ui::menu::{Menu, MenuEntry};
use chef_ui::select::{Select, trigger_focus};
use chef_ui::text_input::{TextInput, TextInputEvent};
use chef_ui::thumbnail::ThumbnailShimmer;
use chef_viewer::{
    grid::GridLayout,
    reload,
    scroll::Layout,
    selection::{ClickModifiers, PageParity, PageSelection},
    sidebar::SidebarLayout,
    split::SharedPageCache,
    spread::{PageMode, SpreadLayout},
};
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage,
    ScrollWheelEvent, Subscription, Window, actions, canvas, div, img, prelude::*, px, rgb, rgba,
    svg,
};
use image::{Frame, RgbaImage};

use crate::find::Find;
use crate::page_ops::{self, DeleteReject};
use crate::password;
use crate::properties;
use crate::settings_dialog::SettingsPanel;
use crate::source_guard::{self, Fingerprint, Verdict};
use crate::theme::{self, Mode};
use chef_ui::i18n;

actions!(
    viewer,
    [
        FocusSearch,
        SelectAllText,
        SelectAllTextDocument,
        CopySelection,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ZoomFitPage,
        RotateViewLeft,
        RotateViewRight,
        FocusZoomInput,
        NextPage,
        PrevPage,
        ToggleFullscreen,
        ToggleNight,
        OpenSettings,
        PrintDocument,
        OpenFile,
        OpenProperties,
        EditBookmarks,
        OpenForms,
        AddFormField,
        FlattenForms,
        ActivateFormWidget,
        RotatePage,
        RotatePageLeft,
        DeletePages,
        DuplicatePages,
        ExtractPages,
        InsertBlankBefore,
        InsertBlankAfter,
        InsertPagesFromFile,
        ReplaceSelectedPages,
        OpenMerge,
        OpenSplit,
        OpenCropResize,
        OpenRemoveBlank,
        OpenGridSplit,
        OpenSmartSplit,
        OpenOpDialog,
        OpenPickerDialog,
        OpenCustomDialog,
        SelectAllPages,
        InvertPageSelection,
        SelectOddPages,
        SelectEvenPages,
        ClearPageSelection,
        UndoEdit,
        RedoEdit,
        SaveEdit,
        OpenFindReplace,
        SaveEditAs,
        RetryRevisionReload,
        SetTwoPage,
        SetBook,
        SetContinuous,
        SetSlideshow,
        SlideNext,
        SlidePrevious,
        ExitSlideshow,
        ObjectDelete,
        ObjectNudgeLeft,
        ObjectNudgeRight,
        ObjectNudgeUp,
        ObjectNudgeDown,
        ObjectToFront,
        ObjectToBack,
        ObjectRemoveSimilar,
        ToggleTextEdit,
        AddText
    ]
);

/// Gắn phím của viewer (theo D67): Ctrl+F tìm, Ctrl+A chọn chữ của trang, Ctrl+C copy,
/// Ctrl+=, Ctrl+−, Ctrl+0 zoom, PageUp và PageDown chuyển trang, F11 toàn màn hình.
/// Gọi một lần khi khởi động app.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-f", FocusSearch, Some("Viewer")),
        KeyBinding::new("ctrl-a", SelectAllText, Some("Viewer")),
        KeyBinding::new("ctrl-c", CopySelection, Some("Viewer")),
        KeyBinding::new("ctrl-=", ZoomIn, Some("Viewer")),
        KeyBinding::new("ctrl--", ZoomOut, Some("Viewer")),
        KeyBinding::new("ctrl-0", ZoomReset, Some("Viewer")),
        KeyBinding::new("pagedown", NextPage, Some("Viewer")),
        KeyBinding::new("pageup", PrevPage, Some("Viewer")),
        KeyBinding::new("f11", ToggleFullscreen, Some("Viewer")),
        KeyBinding::new("left", SlidePrevious, Some("Viewer")),
        KeyBinding::new("right", SlideNext, Some("Viewer")),
        KeyBinding::new("escape", ExitSlideshow, Some("Viewer")),
        KeyBinding::new("enter", ActivateFormWidget, Some("Viewer")),
        KeyBinding::new("space", ActivateFormWidget, Some("Viewer")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("Viewer")),
        KeyBinding::new("ctrl-o", OpenFile, Some("Viewer")),
        KeyBinding::new("ctrl-p", PrintDocument, Some("Viewer")),
        KeyBinding::new("ctrl-d", OpenProperties, Some("Viewer")),
        KeyBinding::new("ctrl-r", RotatePage, Some("Viewer")),
        KeyBinding::new("ctrl-z", UndoEdit, Some("Viewer")),
        KeyBinding::new("ctrl-y", RedoEdit, Some("Viewer")),
        KeyBinding::new("ctrl-s", SaveEdit, Some("Viewer")),
        KeyBinding::new("ctrl-h", OpenFindReplace, Some("Viewer")),
        KeyBinding::new("ctrl-shift-r", RetryRevisionReload, Some("Viewer")),
        KeyBinding::new("delete", ObjectDelete, Some("ObjectSelected")),
        KeyBinding::new("left", ObjectNudgeLeft, Some("ObjectSelected")),
        KeyBinding::new("right", ObjectNudgeRight, Some("ObjectSelected")),
        KeyBinding::new("up", ObjectNudgeUp, Some("ObjectSelected")),
        KeyBinding::new("down", ObjectNudgeDown, Some("ObjectSelected")),
        KeyBinding::new("ctrl-]", ObjectToFront, Some("ObjectSelected")),
        KeyBinding::new("ctrl-[", ObjectToBack, Some("ObjectSelected")),
        KeyBinding::new(
            "ctrl-shift-delete",
            ObjectRemoveSimilar,
            Some("ObjectSelected"),
        ),
    ]);
}

/// Hệ số đổi zoom mỗi nấc, và giới hạn zoom (tỉ lệ so với 100%).
pub(crate) const ZOOM_STEP: f32 = 1.25;
pub(crate) const ZOOM_MIN: f32 = 0.1;
pub(crate) const ZOOM_MAX: f32 = 8.0;

#[derive(Clone, Debug)]
struct ObjectDrag {
    generation: u64,
    sel: crate::objects::ObjectSel,
    handle: chef_viewer::handles::Handle,
    start: [f32; 2],
    cur: [f32; 2],
    shift: bool,
    moved: bool,
}

/// Vùng chữ được chọn: từ điểm bấm (anchor) đến điểm hiện tại (focus), theo (trang, chỉ số ký tự).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Selection {
    anchor: (usize, usize),
    focus: (usize, usize),
}

impl Selection {
    /// Hai đầu của vùng chọn theo thứ tự đọc, đầu trước đầu sau.
    fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }
}

/// Hai ký tự liền nhau nằm ở hai dòng khác nhau (theo hộp dòng).
fn new_line(prev: &CharBox, next: &CharBox) -> bool {
    !prev.line.same_line(&next.line)
}

/// Trần bộ nhớ bitmap trang trong cache (R1 của BLUEPRINT_RUST §2.2). Khởi điểm 256 MB.
const CACHE_BUDGET: usize = 256 * 1024 * 1024;
/// Khoảng cách giữa hai trang, pixel logic.
pub(crate) const PAGE_GAP: f32 = 16.0;
/// Lề hai bên khi vừa chiều rộng, pixel logic.
pub(crate) const MARGIN: f32 = 24.0;
/// Lề ngang khi vừa chiều rộng, khớp PDF.js sau khi quy đổi kích thước trang sang pixel logic.
pub(crate) const FIT_WIDTH_MARGIN: f32 = 28.0;
/// Số trang giữ bitmap đầy đủ ngoài vùng nhìn (R2 của BLUEPRINT_RUST §2.2).
pub(crate) const BUFFER_PAGES: usize = 1;
/// Chiều cao thanh tìm kiếm phía trên trang, pixel logic.
const TOOLBAR_H: f32 = 42.0;
/// Khung vùng trang trong cửa sổ: x, y, rộng, cao (pixel logic).
type ContentBounds = (f32, f32, f32, f32);
/// Chiều cao thanh dưới (số trang và chỉ báo lớp chữ), pixel logic.
const FOOTER_H: f32 = chef_theme::shared::STATUSBAR_H;
/// Số trang lấy mẫu để biết tài liệu có chữ hay là scan (R2.29). Không đọc cả file.
const SAMPLE_PAGES: usize = 8;
/// Chu kỳ kiểm tra kết quả render, mili giây.
pub(crate) const POLL_MS: u64 = 16;
/// Bước cuộn cho một nấc bánh xe khi thiết bị báo theo dòng, pixel.
pub(crate) const LINE_PX: f32 = 40.0;

pub type SharedCache = Arc<Mutex<SharedPageCache<Arc<RenderImage>>>>;

pub fn default_cache_budget() -> usize {
    if std::env::var("CHEF_E2E").as_deref() == Ok("1")
        && let Some(bytes) = std::env::var("CHEF_E2E_CACHE_BUDGET_BYTES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&b| b >= 1024)
    {
        return bytes;
    }
    CACHE_BUDGET
}

pub fn new_shared_cache() -> SharedCache {
    Arc::new(Mutex::new(SharedPageCache::new(default_cache_budget())))
}

pub(crate) fn lock_shared_cache(
    shared: &SharedCache,
) -> std::sync::MutexGuard<'_, SharedPageCache<Arc<RenderImage>>> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
/// Fixed navigation rail for the page thumbnails and document outline.
const SIDEBAR_WIDTH: f32 = 210.0;
const SIDEBAR_HEADER_H: f32 = 40.0;
const THUMBNAIL_WIDTH: f32 = 150.0;
const THUMBNAIL_GAP: f32 = 10.0;
const THUMBNAIL_RASTER_WIDTH: u32 = 150;
const GRID_CELL_WIDTH: f32 = 82.0;
const GRID_GAP: f32 = 8.0;
/// Chiều cao menu trang đầy đủ (18 mục, 5 vạch), dùng để giữ menu trong cửa sổ.
const PAGE_MENU_HEIGHT: f32 = 630.0;
const ORGANIZER_THUMB_WIDTH: f32 = 148.0;
const ORGANIZER_CARD_WIDTH: f32 = 166.0;

pub struct Viewer {
    handle: RenderHandle,
    supervisor: Option<Arc<Mutex<Supervisor>>>,
    search: Entity<TextInput>,
    zoom_input: Entity<TextInput>,
    /// Giữ đăng ký sự kiện của ô tìm và ô thư mục: bỏ thì không còn nhận sự kiện.
    _subscriptions: Vec<Subscription>,
    appearance_observer_installed: bool,
    /// Cài đặt dùng chung của cửa sổ (giao diện, ngôn ngữ, thư mục lưu). Cửa sổ vẽ hộp thoại.
    settings: Entity<SettingsPanel>,
    find: Find,
    /// Tiêu điểm của khung viewer. Bấm vào trang đưa tiêu điểm về đây để Ctrl+A, Ctrl+C hoạt động.
    focus: FocusHandle,
    /// Chữ của các trang nhìn thấy (và vùng giữ), dùng cho chọn và copy.
    texts: HashMap<usize, Arc<PageText>>,
    text_pending: HashMap<usize, Receiver<Reply<PageText>>>,
    form_info: Option<DocFormInfo>,
    form_widgets: HashMap<usize, Vec<FormWidget>>,
    form_widgets_pending: HashMap<usize, Receiver<Reply<PageWidgets>>>,
    hovered_form_widget: Option<String>,
    focused_form_widget: Option<String>,
    forms_open: bool,
    forms_ticket: u64,
    forms_close_on_apply: bool,
    forms_draft: Option<crate::forms_fill::FormDraft>,
    forms_controls: HashMap<String, FormControlState>,
    forms_focus_field: Option<String>,
    forms_focus_pending: bool,
    forms_close_focus: FocusHandle,
    forms_apply_focus: FocusHandle,
    forms_cancel_focus: FocusHandle,
    forms_drawing: bool,
    forms_draw_drag: Option<crate::forms_create::FormDrawDrag>,
    forms_create_pending: Option<crate::forms_create::PendingFormRect>,
    forms_create_draft: crate::forms_create::CreateFormDraft,
    forms_create_name_input: Entity<TextInput>,
    forms_create_label_input: Entity<TextInput>,
    forms_create_options_input: Entity<TextInput>,
    forms_create_maxlen_input: Entity<TextInput>,
    forms_add_focus: FocusHandle,
    forms_create_required_focus: FocusHandle,
    forms_create_cancel_focus: FocusHandle,
    forms_create_submit_focus: FocusHandle,
    forms_flatten_confirm: bool,
    forms_flatten_focus: FocusHandle,
    forms_flatten_cancel_focus: FocusHandle,
    forms_flatten_confirm_focus: FocusHandle,
    selection: Option<Selection>,
    dragging: bool,
    draw_tool: Option<crate::draw::Tool>,
    insert_image: Option<crate::insert_image::ImagePlacement>,
    insert_image_drag: Option<crate::insert_image::ImageDrag>,
    object_mode: bool,
    /// Chế độ Sửa chữ (R7.01, D66): cờ chế độ, vùng chọn chữ, phiên đoạn và nháp chữ mới.
    text_edit: crate::text_edit_state::TextEditState,
    /// Trang đang đọc dòng (`text.getLines`) cho chế độ Sửa chữ: (khóa bản sửa, trang).
    text_reading: Option<(String, usize)>,
    /// Số bản sửa đã áp tại chỗ (`Applied` không đổi `document_generation`): khóa dòng đổi theo nó.
    text_revision: u64,
    /// Ô nhập của khung sửa đoạn (R7.02): có IME, chọn sẵn vùng đã bôi đen (D70).
    text_session_input: Entity<chef_ui::text_area::TextArea>,
    /// Ô gõ của khung chữ mới (Thêm văn bản, R7.07).
    text_draft_input: Entity<chef_ui::text_area::TextArea>,
    /// Khung chữ mới đang được ghi (`overlay.addText` đang chạy): bản sửa đó không bị chặn, khung đóng khi xong.
    text_draft_committing: bool,
    /// Khung chữ mới vừa mở: lấy bàn phím ngay trong lần bấm (phím gõ liền sau không mất, D66).
    text_draft_focus_now: bool,
    text_draft_focus_pending: bool,
    text_session_focus_pending: bool,
    /// Đang kéo chuột chọn chữ trong chế độ Sửa chữ.
    text_dragging: bool,
    /// Đoạn cần chọn lại khi trang đọc lại sau một bản sửa (hàng định dạng, hoàn tác; R7.05).
    text_reselect: Option<crate::format_bar::Reselect>,
    /// Đang đọc danh sách font (`text.listFonts`) cho ô chọn font.
    text_fonts_reading: bool,
    /// Lần xem trước đang hẹn hay đang chạy cho khung sửa (R7.06); thay bằng lần mới thì lần cũ bị bỏ.
    text_preview: Option<gpui::Task<()>>,
    /// `seq` của lần gõ mà câu trả lời xem trước đã về (kênh debug: xem trước đã xong cho chữ hiện tại).
    text_preview_seq: Option<u64>,
    /// Ô nhập của hàng định dạng: cỡ chữ, thụt lề, khoảng dòng, mã màu.
    format_inputs: [Entity<TextInput>; 4],
    /// Ô của bảng thuộc tính đối tượng (R7.11): 0 màu tô, 1 màu viền, 2 độ mờ (%).
    props_inputs: [Entity<TextInput>; 3],
    /// Lưu chờ khung sửa chữ ghi xong hay lệnh đang chạy xong (R7.12, D116).
    save_queued: Option<crate::paragraph_session::SaveKind>,
    /// Số lần Lưu đã phải chờ (kênh debug: E2E biết lần lặp có rơi vào lúc đang ghi).
    saves_deferred: u32,
    /// Lưu đang chờ đã thử ghi khung còn mở một lần (không lặp vô hạn khi khung bị từ chối).
    save_box_commit_tried: bool,
    object_sel: Option<crate::objects::ObjectSel>,
    object_rehit: Option<(usize, [f32; 2])>,
    object_drag: Option<ObjectDrag>,
    draw_gesture: Option<crate::draw::Gesture>,
    draw_color: String,
    draw_width: f32,
    draw_menu_open: bool,
    /// Khung vùng trang đo ở lần vẽ trước (x, y, rộng, cao; tọa độ cửa sổ). Viewer nằm dưới thanh
    /// tab và có thể có dải cảnh báo, thanh tìm kiếm, nên không suy ra được từ kích thước cửa sổ.
    content_bounds: Rc<Cell<Option<ContentBounds>>>,
    doc: Option<DocId>,
    /// Đường dẫn tệp đang mở, để hộp thoại Thuộc tính đọc dung lượng.
    doc_path: Option<PathBuf>,
    /// Tệp người dùng đã mở; khác với `doc_path` sau khi viewer chuyển sang revision.
    source_path: Option<PathBuf>,
    source_fingerprint: Option<Fingerprint>,
    source_password: Option<zeroize::Zeroizing<String>>,
    /// `modelPath` của bố cục đã kiểm tra, chỉ có trong lúc mở hộp thoại Xuất từ màn hình kiểm tra.
    export_model: Option<String>,
    /// Khung ký đã kéo: (thế hệ tài liệu, trang từ 0, rect PDF). Hết hiệu lực khi tài liệu đổi (R6.17).
    sign_box: Option<(u64, usize, [f64; 4])>,
    session_id: Option<String>,
    operation_rx: Option<Receiver<OperationResult>>,
    switch_rx: Option<Receiver<Result<PathBuf, String>>>,
    operation_pending: bool,
    document_generation: u64,
    can_undo: bool,
    can_redo: bool,
    dirty: bool,
    edit_blocked: bool,
    tab_closing: bool,
    close_after_save: bool,
    save_for_close_aborted: bool,
    ready_to_close: bool,
    retry_reload_focus: FocusHandle,
    source_warning: Option<Verdict>,
    source_warning_review: FocusHandle,
    source_warning_reopen: FocusHandle,
    undo_focus: FocusHandle,
    redo_focus: FocusHandle,
    save_focus: FocusHandle,
    bookmark_title: Entity<TextInput>,
    bookmark_close_focus: FocusHandle,
    bookmark_apply_focus: FocusHandle,
    bookmark_draft: Option<crate::bookmarks::Draft>,
    bookmark_ticket: u64,
    bookmark_focus_pending: bool,
    bookmark_drag_target: Option<(Vec<usize>, bool)>,
    note_content: Entity<TextInput>,
    note_author: Entity<TextInput>,
    note_close_focus: FocusHandle,
    note_apply_focus: FocusHandle,
    notes: Vec<crate::notes::Note>,
    notes_open: bool,
    notes_ticket: u64,
    note_form_mode: Option<crate::notes::FormMode>,
    note_filter: crate::notes_list::NoteFilter,
    links: Vec<crate::links::LinkItem>,
    links_open: bool,
    links_loaded: bool,
    links_ticket: u64,
    link_form_mode: Option<crate::links::LinkFormMode>,
    link_kind: crate::links::LinkTargetKind,
    link_target_input: Entity<TextInput>,
    link_close_focus: FocusHandle,
    link_apply_focus: FocusHandle,
    hovered_link: Option<String>,
    image_adjust_open: bool,
    image_adjust_state: crate::image_edit::AdjustState,
    image_crop_input: Entity<TextInput>,
    image_adjust_close_focus: FocusHandle,
    image_adjust_apply_focus: FocusHandle,
    image_fit: crate::image_edit::ImageFit,
    layers: Vec<crate::layers::LayerItem>,
    layers_open: bool,
    layers_loaded: bool,
    layers_ticket: u64,
    layer_selected: Option<String>,
    layer_name_input: Entity<TextInput>,
    layers_close_focus: FocusHandle,
    type_filter_kinds: Vec<String>,
    type_filter_data: Option<crate::layers::TypeFilterData>,
    /// Hộp thoại Thuộc tính (Ctrl+D): số liệu đã đọc lúc mở, và tiêu điểm nút đóng.
    props_open: bool,
    props_view: Option<properties::View>,
    props_close: FocusHandle,
    /// Hộp nhập mật khẩu (R2.26): file đang chờ mật khẩu, ô nhập, và trạng thái lần thử trước.
    password_open: bool,
    password_path: Option<PathBuf>,
    password_wrong: bool,
    password_input: Entity<TextInput>,
    password_handles: password::Handles,
    /// Đặt tiêu điểm vào ô mật khẩu ở khung kế tiếp (sau khi hộp thoại hiện).
    password_focus_pending: bool,
    /// Trả tiêu điểm về khung viewer ở khung kế tiếp (sau khi một hộp thoại đóng mà không có `Window`).
    viewer_focus_pending: bool,
    layout: Option<Layout>,
    spread: Option<SpreadLayout>,
    page_sizes: Vec<(f32, f32)>,
    view_rotation: u8,
    page_mode: PageMode,
    slideshow_restore_fullscreen: Option<bool>,
    sidebar_layout: Option<SidebarLayout>,
    page_grid: Option<GridLayout>,
    organizer_layout_size: Option<(u32, u32)>,
    /// Trang cần hiện sau khi layout viewer vừa chiều rộng mới (đóng organizer).
    goto_after_layout: Option<usize>,
    /// Vừa chiều rộng khi true (mặc định). Ctrl+=, Ctrl+− tắt chế độ này; Ctrl+0 bật lại.
    fit_width: bool,
    fit_page: bool,
    scroll_y: f32,
    viewport: (f32, f32),
    shared_cache: SharedCache,
    cache_owner: u64,
    pending: HashMap<usize, Receiver<Reply<PageImage>>>,
    /// Zoom nhân tỉ lệ màn hình (phần vạn) mà ảnh trong cache được render. Khi nó đổi, ảnh cũ vẫn
    /// hiện (bị kéo giãn) cho đến khi ảnh render lại ở độ phân giải mới về.
    raster_key: u32,
    /// Trang có ảnh trong cache nhưng render ở zoom cũ, cần render lại.
    stale: std::collections::HashSet<usize>,
    bookmarks: Vec<Bookmark>,
    sidebar_outline: bool,
    sidebar_grid: bool,
    sidebar_scroll_y: f32,
    sidebar_visible: Vec<usize>,
    page_selection: PageSelection,
    drag_target: Option<usize>,
    /// Signature fields detected by pdfium; errors fail closed and lock page rewrites.
    document_signed: bool,
    /// Right-click page context menu (R4.05), positioned relative to the viewer root.
    page_context_at: Option<(f32, f32)>,
    /// Menu ⋯ của thanh công cụ khi thu gọn (D96), tính từ gốc viewer.
    toolbar_more_at: Option<(f32, f32)>,
    toolbar_more_focus: Vec<FocusHandle>,
    /// Viewer origin and available size in window coordinates, captured after layout.
    page_context_root: Rc<Cell<Option<ContentBounds>>>,
    page_context_focus: Vec<FocusHandle>,
    pending_open_tabs: Vec<PathBuf>,
    /// Giá trị đặt sẵn của hộp thoại sinh từ schema sắp mở (từ `PendingOp`); `open_process` lấy đi.
    pending_op_values: Option<serde_json::Value>,
    /// Hộp thoại xử lý M5 đang mở (ghép, tách, cắt lề…), nếu có.
    process_host: Option<ProcessHost>,
    thumbnail_cache: HashMap<usize, Arc<RenderImage>>,
    thumbnail_pending: HashMap<usize, Receiver<Reply<PageImage>>>,
    to_drop: Vec<Arc<RenderImage>>,
    message: Option<String>,
    /// Đọc ban đêm: đảo màu trang khi nhận ảnh (night.rs).
    night: bool,
    /// Lớp chữ của tài liệu, xác định từ vài trang mẫu khi mở.
    kind: Option<DocKind>,
}

enum PostSelection {
    Keep,
    AfterDelete(Vec<usize>),
    AfterDuplicate(Vec<usize>),
    AfterInsert { at: usize, count: usize },
    AfterReplace(Vec<usize>),
    AfterReorder(Vec<usize>),
}

#[derive(Clone)]
struct PageDrag {
    pages: Vec<usize>,
}

#[derive(Clone)]
struct BookmarkDrag {
    path: Vec<usize>,
}

enum FormControlState {
    Text {
        input: Entity<TextInput>,
        _sub: Subscription,
    },
    Checkbox {
        focus: FocusHandle,
    },
    Radio {
        item_focuses: Vec<FocusHandle>,
    },
    Dropdown {
        control_id: String,
    },
    Listbox {
        item_focuses: Vec<FocusHandle>,
    },
}

/// Chỉ số hộp thoại sinh từ schema mà lệnh vừa chọn muốn mở, kèm giá trị đặt sẵn cho các trường (lệnh một chạm);
/// bảng lệnh đặt trước khi gửi `OpenOpDialog`.
pub struct PendingOp(pub usize, pub Option<serde_json::Value>);

impl gpui::Global for PendingOp {}

/// Như [`PendingOp`] cho hộp thoại danh sách chọn.
pub struct PendingPicker(pub usize);

impl gpui::Global for PendingPicker {}

/// Như [`PendingOp`] cho hộp thoại viết tay, chỉ số trong `custom_dialogs::CUSTOM`.
pub struct PendingCustom(pub usize);

impl gpui::Global for PendingCustom {}

/// Hộp thoại xử lý M5 đang mở: view để vẽ và đăng ký nghe sự kiện của nó.
struct ProcessHost {
    view: gpui::AnyView,
    _subscription: Subscription,
}

/// Loại hộp thoại xử lý mà viewer mở được.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessKind {
    Merge,
    Split,
    Crop,
    RemoveBlank,
    GridSplit,
    SmartSplit,
    /// Hộp thoại sinh từ schema, chỉ số trong `op_dialog::OPS`.
    Op(usize),
    /// Hộp thoại danh sách chọn, chỉ số trong `picker::PICKERS`.
    Picker(usize),
    /// Hộp thoại viết tay, chỉ số trong `custom_dialogs::CUSTOM`.
    Custom(usize),
}

enum OperationResult {
    Applied {
        generation: u64,
        session_id: String,
        path: PathBuf,
        doc: DocId,
        sizes: Vec<(f32, f32)>,
        changed_pages: Option<serde_json::Value>,
        post_selection: PostSelection,
        notes: Option<Vec<crate::notes::Note>>,
        links: Option<Vec<crate::links::LinkItem>>,
        layers: Option<Vec<crate::layers::LayerItem>>,
        forms: Option<crate::forms_fill::FormDocData>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
        /// Dòng báo sau khi áp (ví dụ danh sách dải của dấu giáp lai), nếu thao tác có.
        note: Option<String>,
    },
    Extracted {
        generation: u64,
        session_id: String,
        output_path: PathBuf,
        #[allow(dead_code)]
        warnings: Vec<String>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    Saved {
        generation: u64,
        session_id: String,
        path: Option<PathBuf>,
        warnings: Vec<String>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    SourceChanged {
        generation: u64,
        verdict: Verdict,
    },
    Failed {
        generation: u64,
        session_id: Option<String>,
        message: String,
        refresh_required: bool,
    },
    BookmarksLoaded {
        generation: u64,
        doc: DocId,
        path: PathBuf,
        ticket: u64,
        session_id: String,
        tree: Vec<serde_json::Value>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    NotesLoaded {
        generation: u64,
        doc: DocId,
        path: PathBuf,
        ticket: u64,
        session_id: String,
        notes: Vec<crate::notes::Note>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    LinksLoaded {
        generation: u64,
        doc: DocId,
        path: PathBuf,
        ticket: u64,
        session_id: String,
        links: Vec<crate::links::LinkItem>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    ObjectHit {
        generation: u64,
        session_id: String,
        selection: Option<crate::objects::ObjectSel>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    TextLines {
        generation: u64,
        session_id: String,
        page_index: usize,
        data: serde_json::Value,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    LayersLoaded {
        generation: u64,
        doc: DocId,
        path: PathBuf,
        ticket: u64,
        session_id: String,
        layers: Vec<crate::layers::LayerItem>,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    TypeFilterLoaded {
        generation: u64,
        session_id: String,
        data: crate::layers::TypeFilterData,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
    FormsLoaded {
        generation: u64,
        doc: DocId,
        path: PathBuf,
        ticket: u64,
        session_id: String,
        data: crate::forms_fill::FormDocData,
        can_undo: bool,
        can_redo: bool,
        dirty: bool,
    },
}

/// Cột thuộc tính trong một khung đo bounds cho kênh debug (`object-panel`).
fn panel_bounds(col: gpui::Stateful<gpui::Div>) -> gpui::AnyElement {
    div()
        .h_full()
        .flex_none()
        .child(col)
        .on_children_prepainted(|bounds, _, _| {
            if let Some(b) = bounds.first() {
                a11y::set_bounds("object-panel", *b);
            }
        })
        .into_any_element()
}

/// Một thay đổi từ bảng thuộc tính đối tượng (R7.11).
#[derive(Clone, Debug)]
enum PropsChange {
    Colour(crate::props_panel::Channel, String),
    Opacity(f64),
    Duplicate,
    Order(crate::objects::Order),
    Delete,
}

enum EditOperation {
    Rotate {
        pages: Vec<usize>,
        angle: i64,
    },
    Delete {
        pages: Vec<usize>,
        page_count: usize,
    },
    Duplicate {
        pages: Vec<usize>,
    },
    Extract {
        pages: Vec<usize>,
        output_path: String,
    },
    InsertBlank {
        at: usize,
        count: usize,
    },
    InsertFromFile {
        at: usize,
        path: String,
    },
    Replace {
        pages: Vec<usize>,
        path: String,
    },
    Reorder {
        order: Vec<usize>,
        selected_after: Vec<usize>,
    },
    ReadBookmarks {
        ticket: u64,
        doc: DocId,
        path: PathBuf,
    },
    ReadNotes {
        ticket: u64,
        doc: DocId,
        path: PathBuf,
    },
    NoteMutation {
        op_id: &'static str,
        params: serde_json::Value,
    },
    ReadLinks {
        ticket: u64,
        doc: DocId,
        path: PathBuf,
    },
    LinkMutation {
        op_id: &'static str,
        params: serde_json::Value,
    },
    ReadLayers {
        ticket: u64,
        doc: DocId,
        path: PathBuf,
    },
    LayerMutation {
        op_id: &'static str,
        params: serde_json::Value,
    },
    ReadForms {
        ticket: u64,
        doc: DocId,
        path: PathBuf,
    },
    FillForms {
        params: serde_json::Value,
        close_dialog: bool,
    },
    AddFormFields {
        field_name: String,
        params_list: Vec<serde_json::Value>,
    },
    FlattenForms {
        fill_params: Option<serde_json::Value>,
        flatten_params: serde_json::Value,
    },
    ViewByType {
        page_index: usize,
        kinds: Vec<String>,
    },
    HitObject {
        page_index: usize,
        point: [f32; 2],
        /// Chế độ Sửa chữ: bỏ qua đối tượng chữ (D69).
        skip_text: bool,
    },
    /// `text.getLines` của một trang cho chế độ Sửa chữ (chỉ đọc, R7.02).
    ReadTextLines {
        page_index: usize,
    },
    SetBookmarks {
        tree: Vec<serde_json::Value>,
        base_doc: DocId,
        base_path: PathBuf,
        base_generation: u64,
    },
    Markup {
        params: serde_json::Value,
    },
    DrawShape {
        op_id: &'static str,
        params: serde_json::Value,
    },
    MarkupColor {
        kind: crate::annots::MarkupKind,
        pages: Vec<(usize, Vec<chef_pdf::text::Rect>)>,
        color_rgba: u32,
    },
    Undo,
    Redo,
    Save(Option<String>),
}

fn run_session_job(
    sup: std::sync::MutexGuard<'_, Supervisor>,
    op_id: &str,
    session_id: &str,
    params: &serde_json::Value,
    track_unknown_as_stale: bool,
) -> Result<serde_json::Value, (String, bool)> {
    let (id, waiter) = match chef_rpc::ops::start(&sup, op_id, Some(session_id), params) {
        Ok(id) => (id, sup.waiter()),
        Err(error) => {
            let refresh = track_unknown_as_stale && edit_error_needs_reload(&error);
            return Err((call_error_text(error), refresh));
        }
    };
    drop(sup);
    match chef_rpc::ops::wait_job_with_waiter(&waiter, &id, Duration::from_secs(120)) {
        chef_rpc::ops::JobEnd::Finished(v) => Ok(v),
        chef_rpc::ops::JobEnd::Failed(error) => {
            Err((call_error_text(CallError::Rpc(error)), false))
        }
        chef_rpc::ops::JobEnd::Cancelled => Err((i18n::t("editor.operationFailed"), false)),
        chef_rpc::ops::JobEnd::TimedOut | chef_rpc::ops::JobEnd::Stopped => {
            let refresh = track_unknown_as_stale
                && reload::requires_revision_reconciliation(
                    reload::MutationKind::RevisionEdit,
                    reload::MutationOutcome::Unknown,
                );
            Err((i18n::t("editor.operationFailed"), refresh))
        }
    }
}

fn call_error_has_unknown_outcome(error: &CallError) -> bool {
    matches!(
        error,
        CallError::Timeout | CallError::Closed | CallError::Io(_)
    )
}

/// Whether a failed revision edit (rotate, undo, redo) may still have been committed by the core,
/// so the displayed revision must be re-read before another edit.
fn edit_error_needs_reload(error: &CallError) -> bool {
    let outcome = if call_error_has_unknown_outcome(error) {
        reload::MutationOutcome::Unknown
    } else {
        reload::MutationOutcome::ExplicitFailure
    };
    reload::requires_revision_reconciliation(reload::MutationKind::RevisionEdit, outcome)
}

/// `canUndo`, `canRedo` and `dirty` of a session state object; a missing field reads as false.
struct SessionFlags {
    can_undo: bool,
    can_redo: bool,
    dirty: bool,
}

impl SessionFlags {
    fn read(state: &serde_json::Value) -> SessionFlags {
        let flag = |key: &str| {
            state
                .get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        SessionFlags {
            can_undo: flag("canUndo"),
            can_redo: flag("canRedo"),
            dirty: flag("dirty"),
        }
    }
}

/// Tài liệu có chữ, không có chữ (scan) hay hỗn hợp (R2.29).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    Text,
    Scan,
    Mixed,
}

impl DocKind {
    /// Tên ngắn cho kênh debug.
    fn as_str(self) -> &'static str {
        match self {
            DocKind::Text => "text",
            DocKind::Scan => "scan",
            DocKind::Mixed => "mixed",
        }
    }

    fn label(self) -> &'static str {
        match self {
            DocKind::Text => "Có chữ",
            DocKind::Scan => "Scan, không có chữ",
            DocKind::Mixed => "Hỗn hợp: có chữ và scan",
        }
    }
}

impl Viewer {
    fn open_page_context(
        &mut self,
        page: usize,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_selection = self.page_selection.context_select(page);
        let (origin_x, origin_y, width, height) = self.page_context_root.get().unwrap_or((
            0.0,
            0.0,
            window.viewport_size().width.as_f32(),
            window.viewport_size().height.as_f32(),
        ));
        let menu_x = (x - origin_x).clamp(0.0, (width - 248.0).max(0.0));
        let menu_y = (y - origin_y).clamp(0.0, (height - PAGE_MENU_HEIGHT).max(0.0));
        self.page_context_at = Some((menu_x, menu_y));
        let focus = self.page_context_focus[0].clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    fn close_page_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page_context_at = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn toggle_toolbar_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_more_at = match self.toolbar_more_at {
            Some(_) => None,
            None => {
                let width = window.viewport_size().width.as_f32();
                Some(((width - 260.0).max(0.0), TOOLBAR_H))
            }
        };
        if self.toolbar_more_at.is_some() {
            let focus = self.toolbar_more_focus[0].clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        cx.notify();
    }

    fn close_toolbar_more(&mut self, cx: &mut Context<Self>) {
        self.toolbar_more_at = None;
        cx.notify();
    }

    fn toolbar_more_menu(&self, x: f32, y: f32, dark: bool, cx: &mut Context<Self>) -> Menu {
        let entity = cx.entity();
        let dispatch = entity.clone();
        let dismiss = entity;
        let f = &self.toolbar_more_focus;
        let doc_disabled = self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.doc.is_none();
        let save_as_disabled = self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.session_id.is_none();
        let entries = vec![
            MenuEntry::new(
                "toolbar-more-save-as",
                f[0].clone(),
                i18n::t("editor.saveAs"),
            )
            .disabled(save_as_disabled),
            MenuEntry::new("toolbar-more-forms", f[1].clone(), i18n::t("forms.title"))
                .disabled(doc_disabled),
            MenuEntry::new(
                "toolbar-more-insert-image",
                f[2].clone(),
                i18n::t("overlay.cmd.addImage"),
            )
            .disabled(doc_disabled),
            MenuEntry::new("toolbar-more-links", f[3].clone(), i18n::t("links.cmd"))
                .disabled(doc_disabled),
            MenuEntry::new("toolbar-more-layers", f[4].clone(), i18n::t("layers.title"))
                .disabled(doc_disabled),
            MenuEntry::new(
                "toolbar-more-rotate-page",
                f[5].clone(),
                i18n::t("editor.rotateFirst"),
            )
            .disabled(doc_disabled),
            MenuEntry::separator("toolbar-more-separator-0", f[6].clone()),
            MenuEntry::new(
                "toolbar-more-fit-width",
                f[7].clone(),
                i18n::t("zoom.fitWidth"),
            ),
            MenuEntry::new(
                "toolbar-more-fit-page",
                f[8].clone(),
                i18n::t("zoom.fitPage"),
            ),
            MenuEntry::separator("toolbar-more-separator-1", f[9].clone()),
            MenuEntry::new(
                "toolbar-more-rotate-left",
                f[10].clone(),
                i18n::t("zoom.rotateLeft"),
            ),
            MenuEntry::new(
                "toolbar-more-rotate-right",
                f[11].clone(),
                i18n::t("zoom.rotateRight"),
            ),
            MenuEntry::separator("toolbar-more-separator-2", f[12].clone()),
            MenuEntry::new(
                "toolbar-more-continuous",
                f[13].clone(),
                i18n::t("commands.modeContinuous"),
            ),
            MenuEntry::new(
                "toolbar-more-two-page",
                f[14].clone(),
                i18n::t("commands.modeTwoPage"),
            ),
            MenuEntry::new(
                "toolbar-more-book",
                f[15].clone(),
                i18n::t("commands.modeBook"),
            ),
            MenuEntry::new(
                "toolbar-more-slideshow",
                f[16].clone(),
                i18n::t("commands.modeSlideshow"),
            ),
        ];
        Menu::new("toolbar-more-menu", String::new(), entries)
            .at(x, y)
            .width(240.0)
            .dark(dark)
            .on_select_id(move |id, window, cx| {
                dispatch.update(cx, |this, cx| {
                    this.toolbar_more_at = None;
                    match id.as_str() {
                        "toolbar-more-save-as" => {
                            this.request_save(crate::paragraph_session::SaveKind::SaveAs, cx)
                        }
                        "toolbar-more-forms" => this.open_forms_dialog(None, cx),
                        "toolbar-more-insert-image" => this.toggle_insert_image(cx),
                        "toolbar-more-links" => this.open_links_editor(cx),
                        "toolbar-more-layers" => this.open_layers_panel(cx),
                        "toolbar-more-rotate-page" => this.begin_rotate_page(90, cx),
                        "toolbar-more-fit-width" => this.reset_zoom(),
                        "toolbar-more-fit-page" => this.fit_to_page(),
                        "toolbar-more-rotate-left" => this.rotate_view(-1, cx),
                        "toolbar-more-rotate-right" => this.rotate_view(1, cx),
                        "toolbar-more-continuous" => this.set_page_mode(PageMode::Continuous, cx),
                        "toolbar-more-two-page" => this.set_page_mode(PageMode::TwoPage, cx),
                        "toolbar-more-book" => this.set_page_mode(PageMode::Book, cx),
                        "toolbar-more-slideshow" => this.enter_slideshow(window, cx),
                        _ => {}
                    }
                    cx.notify();
                });
            })
            .on_dismiss(move |_, cx| dismiss.update(cx, |this, cx| this.close_toolbar_more(cx)))
    }

    fn page_context_menu(&self, x: f32, y: f32, dark: bool, cx: &mut Context<Self>) -> Menu {
        let entity = cx.entity();
        let dispatch = entity.clone();
        let dismiss = entity;
        let count = self.page_selection.len().max(1);
        let blocked =
            self.document_signed || self.edit_blocked || self.operation_pending || self.tab_closing;
        let all_selected = self.page_selection.len() >= self.page_sizes.len();
        let focus = &self.page_context_focus;
        let entries = vec![
            MenuEntry::new(
                "page-menu-create-pdf",
                focus[0].clone(),
                i18n::tn("pageMenu.createPdf", count as i64, &[]),
            )
            .icon("⇧"),
            MenuEntry::new(
                "page-menu-open",
                focus[1].clone(),
                i18n::t("pages.openInViewer"),
            )
            .shortcut("Enter")
            .icon("↗"),
            MenuEntry::separator("page-menu-separator-0", focus[18].clone()),
            MenuEntry::new(
                "page-menu-select-all",
                focus[2].clone(),
                i18n::t("pageMenu.selectAll"),
            )
            .shortcut("Ctrl+A")
            .icon("☷")
            .disabled(all_selected),
            MenuEntry::new(
                "page-menu-invert",
                focus[3].clone(),
                i18n::t("pageMenu.invertSelection"),
            )
            .icon("⇄")
            .disabled(all_selected),
            MenuEntry::new(
                "page-menu-odd",
                focus[4].clone(),
                i18n::t("pageMenu.selectOdd"),
            )
            .icon("☷"),
            MenuEntry::new(
                "page-menu-even",
                focus[5].clone(),
                i18n::t("pageMenu.selectEven"),
            )
            .icon("☷"),
            MenuEntry::separator("page-menu-separator-1", focus[19].clone()),
            MenuEntry::new(
                "page-menu-rotate-left",
                focus[6].clone(),
                i18n::t("pages.rotateLeft"),
            )
            .icon("↶")
            .disabled(blocked),
            MenuEntry::new(
                "page-menu-rotate-right",
                focus[7].clone(),
                i18n::t("pages.rotateRight"),
            )
            .icon("↷")
            .disabled(blocked),
            MenuEntry::new(
                "page-menu-duplicate",
                focus[8].clone(),
                i18n::t("pages.duplicate"),
            )
            .shortcut("Ctrl+D")
            .icon("▣")
            .disabled(blocked),
            MenuEntry::separator("page-menu-separator-2", focus[20].clone()),
            MenuEntry::new(
                "page-menu-stamp",
                focus[9].clone(),
                i18n::t("pageMenu.stamp"),
            )
            .icon("▤")
            .disabled(true),
            MenuEntry::new(
                "page-menu-compress",
                focus[10].clone(),
                i18n::t("pageMenu.compress"),
            )
            .icon("⇣")
            .disabled(true),
            MenuEntry::new(
                "page-menu-to-images",
                focus[11].clone(),
                i18n::t("pageMenu.toImages"),
            )
            .icon("▧")
            .disabled(true),
            MenuEntry::separator("page-menu-separator-3", focus[21].clone()),
            MenuEntry::new(
                "page-menu-insert-blank-before",
                focus[12].clone(),
                i18n::t("pages.insertBlankBefore"),
            )
            .icon("＋")
            .disabled(blocked),
            MenuEntry::new(
                "page-menu-insert-blank-after",
                focus[13].clone(),
                i18n::t("pages.insertBlankAfter"),
            )
            .icon("＋")
            .disabled(blocked),
            MenuEntry::new(
                "page-menu-insert-file",
                focus[14].clone(),
                i18n::t("pages.insertFromFile"),
            )
            .icon("⇧")
            .disabled(blocked),
            MenuEntry::new(
                "page-menu-insert-images",
                focus[15].clone(),
                i18n::t("pages.insertImages"),
            )
            .icon("▧")
            .disabled(true),
            MenuEntry::new(
                "page-menu-paste-image",
                focus[16].clone(),
                i18n::t("pages.insertClipboard"),
            )
            .icon("▣")
            .disabled(true),
            MenuEntry::separator("page-menu-separator-4", focus[22].clone()),
            MenuEntry::new(
                "page-menu-delete",
                focus[17].clone(),
                if count > 1 {
                    i18n::tn("pages.deleteN", count as i64, &[])
                } else {
                    i18n::t("pages.delete")
                },
            )
            .shortcut("Del")
            .icon("×")
            .danger(true)
            .disabled(blocked || count >= self.page_sizes.len()),
        ];
        Menu::new("page-context-menu", i18n::t("pages.gridLabel"), entries)
            .at(x, y)
            .width(274.0)
            .dark(dark)
            .on_select_id(move |id, window, cx| {
                dispatch.update(cx, |this, cx| {
                    this.page_context_at = None;
                    match id.as_str() {
                        "page-menu-create-pdf" => this.begin_extract_pages(cx),
                        "page-menu-open" => {
                            if let Some(page) = this.page_selection.focus() {
                                if this.sidebar_grid {
                                    this.sidebar_grid = false;
                                    this.clear_thumbnail_state();
                                    this.goto_after_layout = Some(page);
                                } else {
                                    this.go_to_page(page);
                                }
                            }
                        }
                        "page-menu-select-all" => {
                            this.page_selection = PageSelection::select_all(this.page_sizes.len())
                        }
                        "page-menu-invert" => {
                            this.page_selection = this.page_selection.invert(this.page_sizes.len())
                        }
                        "page-menu-odd" => {
                            this.page_selection = PageSelection::select_by_parity(
                                this.page_sizes.len(),
                                PageParity::Odd,
                            )
                        }
                        "page-menu-even" => {
                            this.page_selection = PageSelection::select_by_parity(
                                this.page_sizes.len(),
                                PageParity::Even,
                            )
                        }
                        "page-menu-rotate-left" => this.begin_rotate_page(270, cx),
                        "page-menu-rotate-right" => this.begin_rotate_page(90, cx),
                        "page-menu-duplicate" => this.begin_duplicate_pages(cx),
                        "page-menu-insert-blank-before" => this.begin_insert_blank(false, cx),
                        "page-menu-insert-blank-after" => this.begin_insert_blank(true, cx),
                        "page-menu-insert-file" => this.begin_insert_from_file(cx),
                        "page-menu-delete" => this.begin_delete_pages(cx),
                        _ => {}
                    }
                    window.focus(&this.focus, cx);
                    cx.notify();
                });
                window.refresh();
            })
            .on_dismiss(move |window, cx| {
                dismiss.update(cx, |this, cx| this.close_page_context(window, cx))
            })
    }

    fn clear_thumbnail_state(&mut self) {
        self.thumbnail_pending.clear();
        self.drag_target = None;
        crate::debug::set_sidebar_drag_target(None);
        for (_, image) in self.thumbnail_cache.drain() {
            self.to_drop.push(image);
        }
        self.sidebar_visible.clear();
    }

    fn finish_page_drag(&mut self, drag: &PageDrag, cx: &mut Context<Self>) {
        let target = self.drag_target.take();
        crate::debug::set_sidebar_drag_target(None);
        let Some(target) = target else {
            cx.notify();
            return;
        };
        if self.document_signed || self.operation_pending || self.edit_blocked || self.tab_closing {
            cx.notify();
            return;
        }
        let pages: Vec<_> = (0..self.page_sizes.len()).collect();
        if let Some(plan) = page_ops::reorder_plan(&pages, &drag.pages, target) {
            self.begin_edit(
                EditOperation::Reorder {
                    order: plan.order,
                    selected_after: plan.selected_after,
                },
                cx,
            );
        } else {
            cx.notify();
        }
    }

    fn retry_revision_reload(&mut self, cx: &mut Context<Self>) {
        if !self.edit_blocked || self.operation_pending {
            return;
        }
        let (Some(supervisor), Some(session_id)) =
            (self.supervisor.clone(), self.session_id.clone())
        else {
            self.message = Some(i18n::t("editor.coreUnavailable"));
            cx.notify();
            return;
        };
        self.operation_pending = true;
        let generation = self.document_generation;
        let handle = self.handle.clone();
        let (tx, rx) = channel();
        self.operation_rx = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let sup = supervisor
                    .lock()
                    .map_err(|_| i18n::t("editor.coreUnavailable"))?;
                let state = sup
                    .request(
                        "session.state",
                        &serde_json::json!({"sessionId":session_id}),
                    )
                    .map_err(call_error_text)?;
                let path = state
                    .get("revisionPath")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from)
                    .ok_or_else(|| i18n::t("editor.revisionMissing"))?;
                drop(sup);
                let (doc, sizes) = load_revision(&handle, path.clone())?;
                let SessionFlags {
                    can_undo,
                    can_redo,
                    dirty,
                } = SessionFlags::read(&state);
                let applied = OperationResult::Applied {
                    generation,
                    session_id: session_id.clone(),
                    path,
                    doc,
                    sizes,
                    changed_pages: Some(serde_json::Value::String("all".into())),
                    post_selection: PostSelection::Keep,
                    notes: None,
                    links: None,
                    layers: None,
                    forms: None,
                    can_undo,
                    can_redo,
                    dirty,
                    note: None,
                };
                if let Err(std::sync::mpsc::SendError(OperationResult::Applied { doc, .. })) =
                    tx.send(applied)
                {
                    close_render_doc_handle(&handle, doc);
                }
                Ok::<(), String>(())
            })();
            if let Err(message) = result {
                let _ = tx.send(OperationResult::Failed {
                    generation,
                    session_id: Some(session_id),
                    message,
                    refresh_required: true,
                });
            }
        });
        cx.notify();
    }

    /// Xin lưu (R7.12, D116): khung sửa chữ đang mở thì ghi nó trước; khung đang ghi hay lệnh khác đang chạy
    /// thì lưu chờ xong (trước đây lưu bị bỏ không một lời).
    fn request_save(&mut self, kind: crate::paragraph_session::SaveKind, cx: &mut Context<Self>) {
        use crate::paragraph_session::{SavePlan, save_plan};
        self.save_box_commit_tried = false;
        match save_plan(
            &self.text_edit,
            self.text_draft_committing,
            self.operation_pending,
        ) {
            SavePlan::SaveNow => self.run_save(kind, cx),
            SavePlan::Wait => {
                self.save_queued = Some(kind);
                self.saves_deferred = self.saves_deferred.wrapping_add(1);
            }
            SavePlan::CommitParagraph => {
                self.save_queued = Some(kind);
                self.saves_deferred = self.saves_deferred.wrapping_add(1);
                self.save_box_commit_tried = true;
                self.commit_text_session(cx);
                self.run_queued_save(cx);
            }
            SavePlan::CommitDraft => {
                self.save_queued = Some(kind);
                self.saves_deferred = self.saves_deferred.wrapping_add(1);
                self.save_box_commit_tried = true;
                self.commit_text_draft(cx);
                self.run_queued_save(cx);
            }
        }
        cx.notify();
    }

    fn run_save(&mut self, kind: crate::paragraph_session::SaveKind, cx: &mut Context<Self>) {
        match kind {
            crate::paragraph_session::SaveKind::Save => {
                self.begin_edit(EditOperation::Save(None), cx)
            }
            crate::paragraph_session::SaveKind::SaveAs => self.begin_save_as(cx),
        }
    }

    /// Chạy lưu đang chờ khi khung đã đóng và không lệnh nào chạy. Không còn gì đang chạy mà khung vẫn mở
    /// (lệnh ghi bị từ chối) thì bỏ lưu. Trả `true` khi có việc.
    fn run_queued_save(&mut self, cx: &mut Context<Self>) -> bool {
        use crate::paragraph_session::{QueuedStep, queued_step};
        let Some(kind) = self.save_queued else {
            return false;
        };
        match queued_step(
            &self.text_edit,
            self.text_draft_committing,
            self.operation_pending,
            self.save_box_commit_tried,
        ) {
            QueuedStep::Run => {
                self.save_queued = None;
                self.run_save(kind, cx);
                true
            }
            QueuedStep::Wait => false,
            QueuedStep::CommitBox => {
                // Lưu được xin lúc lõi bận việc khác (đọc dòng) khi khung còn mở: ghi khung một lần.
                self.save_box_commit_tried = true;
                if self.text_edit.session.is_some() {
                    self.commit_text_session(cx);
                } else {
                    self.commit_text_draft(cx);
                }
                true
            }
            QueuedStep::Drop => {
                self.save_queued = None;
                true
            }
        }
    }

    /// Lưu thành: hỏi đường dẫn rồi lưu. E2E đặt sẵn đường dẫn qua `CHEF_E2E_SAVE_AS_PATH`, vì
    /// hộp thoại gốc của Windows không điều khiển được qua kênh debug.
    fn begin_save_as(&mut self, cx: &mut Context<Self>) {
        let e2e_path = (std::env::var("CHEF_E2E").as_deref() == Ok("1"))
            .then(|| std::env::var_os("CHEF_E2E_SAVE_AS_PATH"))
            .flatten()
            .map(PathBuf::from);
        let path = e2e_path.or_else(|| {
            let suggested = self
                .source_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "document.pdf".into());
            crate::dialogs::save_pdf(
                self.settings.read(cx).save_dir().map(std::path::Path::new),
                &suggested,
            )
        });
        if let Some(path) = path {
            self.begin_edit(EditOperation::Save(Some(path.display().to_string())), cx);
        } else {
            self.abort_close_after_save();
        }
    }

    fn abort_close_after_save(&mut self) {
        if self.close_after_save {
            self.close_after_save = false;
            self.save_for_close_aborted = true;
        }
    }

    pub fn save_for_close(&mut self, cx: &mut Context<Self>) {
        self.save_for_close_aborted = false;
        self.close_after_save = true;
        if self.source_path.is_some() {
            self.begin_edit(EditOperation::Save(None), cx);
        } else {
            self.begin_save_as(cx);
        }
    }

    pub fn is_saving_for_close(&self) -> bool {
        self.close_after_save
    }

    pub fn has_save_for_close_aborted(&self) -> bool {
        self.save_for_close_aborted
    }

    pub fn take_save_for_close_aborted(&mut self) -> bool {
        std::mem::take(&mut self.save_for_close_aborted)
    }

    pub fn take_ready_to_close(&mut self) -> bool {
        std::mem::take(&mut self.ready_to_close)
    }

    pub fn has_ready_to_close(&self) -> bool {
        self.ready_to_close
    }

    pub fn has_pending_open_tabs(&self) -> bool {
        !self.pending_open_tabs.is_empty()
    }

    pub fn take_pending_open_tabs(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.pending_open_tabs)
    }

    fn current_page_index(&self) -> usize {
        let vh = self.content_height();
        self.spread
            .as_ref()
            .and_then(|s| s.visible_pages(self.scroll_y, vh).first().copied())
            .or_else(|| {
                self.layout
                    .as_ref()
                    .map(|l| *l.visible(self.scroll_y, vh).start())
            })
            .unwrap_or(0)
    }

    fn target_pages(&self) -> Vec<usize> {
        let current_page = self.current_page_index();
        self.page_selection
            .target_pages(current_page, self.page_sizes.len())
    }

    fn begin_rotate_page(&mut self, angle: i64, cx: &mut Context<Self>) {
        let pages = self.target_pages();
        if pages.is_empty() {
            return;
        }
        self.begin_edit(EditOperation::Rotate { pages, angle }, cx);
    }

    fn begin_delete_pages(&mut self, cx: &mut Context<Self>) {
        let pages = self.target_pages();
        match page_ops::delete_params(&pages, self.page_sizes.len()) {
            Ok(_) => self.begin_edit(
                EditOperation::Delete {
                    pages,
                    page_count: self.page_sizes.len(),
                },
                cx,
            ),
            Err(DeleteReject::CannotDeleteAll) => {
                self.message = Some(i18n::t("pages.cannotDeleteAll"));
                cx.notify();
            }
            Err(DeleteReject::EmptySelection | DeleteReject::OutOfRange) => {}
        }
    }

    fn begin_duplicate_pages(&mut self, cx: &mut Context<Self>) {
        let pages = self.target_pages();
        if pages.is_empty() {
            return;
        }
        self.begin_edit(EditOperation::Duplicate { pages }, cx);
    }

    fn begin_insert_blank(&mut self, after: bool, cx: &mut Context<Self>) {
        let targets = self.target_pages();
        let page = if after {
            targets.last().copied()
        } else {
            targets.first().copied()
        };
        let Some(page) = page else {
            return;
        };
        let at = (page + usize::from(after)).min(self.page_sizes.len());
        self.begin_edit(EditOperation::InsertBlank { at, count: 1 }, cx);
    }

    fn choose_source_pdf(&self, cx: &Context<Self>) -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("CHEF_E2E_PAGE_SOURCE") {
            return Some(PathBuf::from(path));
        }
        let initial_dir = self
            .source_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(PathBuf::from)
            .or_else(|| self.settings.read(cx).save_dir().map(PathBuf::from));
        crate::dialogs::open_pdfs(initial_dir.as_deref())
            .into_iter()
            .next()
    }

    fn begin_insert_from_file(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.target_pages().first().copied() else {
            return;
        };
        let Some(path) = self.choose_source_pdf(cx) else {
            return;
        };
        self.begin_edit(
            EditOperation::InsertFromFile {
                at: page,
                path: path.display().to_string(),
            },
            cx,
        );
    }

    fn begin_replace_pages(&mut self, cx: &mut Context<Self>) {
        let pages = self.target_pages();
        if pages.is_empty() {
            return;
        }
        let Some(path) = self.choose_source_pdf(cx) else {
            return;
        };
        self.begin_edit(
            EditOperation::Replace {
                pages,
                path: path.display().to_string(),
            },
            cx,
        );
    }

    /// Ảnh chụp trạng thái cho hộp thoại xử lý (không giữ tham chiếu tới viewer).
    fn process_context(&self, cx: &Context<Self>) -> crate::process::ProcessContext {
        let bookmarks = (!self.bookmarks.is_empty()).then(|| {
            self.bookmarks
                .iter()
                .filter_map(|b| b.page_index.map(|page| (b.depth, page + 1)))
                .collect()
        });
        crate::process::ProcessContext {
            supervisor: self.supervisor.clone(),
            session_id: self.session_id.clone(),
            source: self.source_path.clone(),
            guard: self.source_fingerprint.clone(),
            password: self.source_password.clone(),
            file_name: self.tab_title(),
            page_count: self.page_sizes.len(),
            target_pages: self.target_pages(),
            page_sizes: self.page_sizes.clone(),
            dirty: self.dirty,
            signed: self.document_signed,
            bookmarks,
            initial_dir: self.settings.read(cx).save_dir().map(PathBuf::from),
            dark: theme::is_dark(self.settings.read(cx).mode()),
            settings: Some(self.settings.clone()),
            render: self.doc.map(|doc| (self.handle.clone(), doc)),
            model_path: self.export_model.clone(),
            placed_box: self
                .sign_box
                .filter(|(generation, ..)| *generation == self.document_generation)
                .map(|(_, page, rect)| (page, rect)),
        }
    }

    /// Mở hộp thoại công cụ tương ứng với ô trên màn hình Start.
    pub(crate) fn open_start_tool(
        &mut self,
        tile_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::custom_dialogs::{CUSTOM, Custom};
        let custom_index = |kind: Custom| CUSTOM.iter().position(|spec| spec.kind == kind);
        match tile_id {
            "start-merge" => self.open_process(ProcessKind::Merge, window, cx),
            "start-split" => self.open_process(ProcessKind::Split, window, cx),
            "start-scan" => {
                if let Some(index) = custom_index(Custom::Scan) {
                    self.open_process(ProcessKind::Custom(index), window, cx);
                }
            }
            "start-sign" => {
                if let Some(index) = custom_index(Custom::SignDoc) {
                    self.open_process(ProcessKind::Custom(index), window, cx);
                }
            }
            "start-stamp" => {
                if let Some(index) = custom_index(Custom::Stamp) {
                    self.open_process(ProcessKind::Custom(index), window, cx);
                }
            }
            "start-compress" => {
                if let Some(index) = custom_index(Custom::Compress) {
                    self.open_process(ProcessKind::Custom(index), window, cx);
                }
            }
            _ => {}
        }
    }

    /// Mở hộp thoại xử lý. Thao tác sửa trang bị chặn khi tài liệu đã ký số hoặc đang bận.
    fn open_process(&mut self, kind: ProcessKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.process_host.is_some() {
            return;
        }
        let edits_pages = matches!(
            kind,
            ProcessKind::Crop | ProcessKind::RemoveBlank | ProcessKind::GridSplit
        );
        let op_spec = match kind {
            ProcessKind::Op(index) => crate::op_dialog::OPS.get(index),
            _ => None,
        };
        let custom_spec = match kind {
            ProcessKind::Custom(index) => crate::custom_dialogs::CUSTOM.get(index),
            _ => None,
        };
        let needs_document = match (kind, op_spec) {
            (ProcessKind::Merge, _) => false,
            (ProcessKind::Op(_), Some(spec)) => spec.needs_document(),
            (ProcessKind::Custom(_), _) => custom_spec.is_some_and(|spec| spec.needs_document),
            _ => true,
        };
        let picker_edits = matches!(kind, ProcessKind::Picker(_));
        if needs_document && self.page_sizes.is_empty() {
            return;
        }
        let edits_pages = edits_pages
            || picker_edits
            || op_spec.is_some_and(|spec| spec.edits_document())
            || custom_spec.is_some_and(|spec| spec.edits_document);
        if edits_pages && self.document_signed {
            self.message = Some(i18n::t("pageTools.signedBlocked"));
            cx.notify();
            return;
        }
        if self.tab_closing
            || self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
        {
            return;
        }
        let ctx = self.process_context(cx);
        let return_to = self.focus.clone();
        let (view, subscription): (gpui::AnyView, Subscription) = match kind {
            ProcessKind::Merge => {
                let initial = self.source_path.clone().into_iter().collect();
                let entity =
                    cx.new(|cx| crate::merge::MergeDialog::new(ctx, initial, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::Split => {
                let entity = cx.new(|cx| crate::split::SplitDialog::new(ctx, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::Crop => {
                let entity = cx.new(|cx| {
                    crate::crop_page::CropDialog::new(
                        ctx,
                        crate::crop_page::Kind::Crop,
                        return_to,
                        cx,
                    )
                });
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::RemoveBlank => {
                let entity = cx.new(|cx| crate::blank_pages::BlankDialog::new(ctx, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::GridSplit => {
                let entity =
                    cx.new(|cx| crate::split_page::GridSplitDialog::new(ctx, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::Op(_) => {
                let initial = self.pending_op_values.take();
                let Some(spec) = op_spec else {
                    return;
                };
                if let Some(custom) = crate::custom_dialogs::override_for(spec.id)
                    && let Some(opened) =
                        (custom.open)(custom.kind, ctx.clone(), return_to.clone(), window, cx)
                {
                    opened
                } else {
                    let entity = cx.new(|cx| {
                        crate::op_dialog::OpDialog::new(spec, ctx, return_to, initial, cx)
                    });
                    let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                    (entity.into(), sub)
                }
            }
            ProcessKind::Custom(_) => {
                let Some(spec) = custom_spec else {
                    return;
                };
                let Some(opened) = (spec.open)(spec.kind, ctx, return_to, window, cx) else {
                    self.message = Some(i18n::t("palette.group.soon"));
                    cx.notify();
                    return;
                };
                opened
            }
            ProcessKind::Picker(index) => {
                let Some(spec) = crate::picker::PICKERS.get(index) else {
                    return;
                };
                let entity =
                    cx.new(|cx| crate::picker::PickerDialog::new(spec, ctx, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
            ProcessKind::SmartSplit => {
                let entity =
                    cx.new(|cx| crate::smart_split::SmartSplitDialog::new(ctx, return_to, cx));
                let sub = cx.subscribe_in(&entity, window, Self::on_process_event);
                (entity.into(), sub)
            }
        };
        self.process_host = Some(ProcessHost {
            view,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Việc của viewer khi hộp thoại xử lý yêu cầu: đóng, mở file kết quả, hoặc chạy thao tác đổi
    /// revision qua `begin_edit` (vẽ lại trang, hoàn tác, đối soát revision như mọi thao tác trang).
    pub(crate) fn on_process_event<T: 'static>(
        &mut self,
        _entity: &Entity<T>,
        event: &crate::process::ProcessEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::process::ProcessEvent;
        match event {
            ProcessEvent::Close => self.close_process(window, cx),
            ProcessEvent::OpenFile(path) => {
                self.pending_open_tabs.push(path.clone());
                self.close_process(window, cx);
            }
            ProcessEvent::OpenCustom(kind) => {
                self.close_process(window, cx);
                if let Some(index) = crate::custom_dialogs::CUSTOM
                    .iter()
                    .position(|spec| spec.kind == *kind)
                {
                    self.open_process(ProcessKind::Custom(index), window, cx);
                }
            }
            ProcessEvent::PlaceSignBox => {
                self.close_process(window, cx);
                self.insert_image = Some(crate::insert_image::ImagePlacement::for_signature());
                self.insert_image_drag = None;
                self.object_mode = false;
                crate::edit_mode::leave(&mut self.text_edit);
                self.object_sel = None;
                self.object_rehit = None;
                self.object_drag = None;
                self.draw_tool = None;
                self.draw_gesture = None;
                self.forms_drawing = false;
                self.forms_draw_drag = None;
                self.selection = None;
                self.message = Some(i18n::t("signDoc.dragHint"));
                cx.notify();
            }
            ProcessEvent::OpenExport(model_path) => {
                self.close_process(window, cx);
                if let Some(index) = crate::custom_dialogs::CUSTOM
                    .iter()
                    .position(|spec| spec.kind == crate::custom_dialogs::Custom::DocumentExport)
                {
                    self.export_model = Some(model_path.clone());
                    self.open_process(ProcessKind::Custom(index), window, cx);
                    self.export_model = None;
                }
            }
            ProcessEvent::ApplyRevision { op_id, params } => {
                let (op_id, params) = (*op_id, params.clone());
                self.close_process(window, cx);
                self.begin_edit(EditOperation::DrawShape { op_id, params }, cx);
            }
        }
    }

    fn close_process(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.process_host.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn begin_extract_pages(&mut self, cx: &mut Context<Self>) {
        if self.tab_closing
            || self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
        {
            return;
        }
        let pages = self.target_pages();
        if pages.is_empty() {
            return;
        }
        let e2e_path = (std::env::var("CHEF_E2E").as_deref() == Ok("1"))
            .then(|| std::env::var_os("CHEF_E2E_EXTRACT_PATH"))
            .flatten()
            .map(PathBuf::from);
        let path = e2e_path.or_else(|| {
            let source_name = self.tab_title();
            let suggested = page_ops::suggested_extract_filename(
                &source_name,
                &i18n::t("pages.extractSuffix"),
                &pages,
            );
            let initial_dir = self
                .source_path
                .as_deref()
                .and_then(std::path::Path::parent)
                .map(PathBuf::from)
                .or_else(|| self.settings.read(cx).save_dir().map(PathBuf::from));
            crate::dialogs::save_pdf(initial_dir.as_deref(), &suggested)
        });
        if let Some(path) = path {
            if page_ops::output_conflicts_with_protected_path(
                &path,
                &[self.source_path.as_deref(), self.doc_path.as_deref()],
            ) {
                self.message = Some(i18n::t("pages.extractOutputSameFile"));
                cx.notify();
                return;
            }
            self.begin_edit(
                EditOperation::Extract {
                    pages,
                    output_path: path.display().to_string(),
                },
                cx,
            );
        }
    }

    fn begin_edit(&mut self, operation: EditOperation, cx: &mut Context<Self>) {
        if (crate::text_replace::session_blocks_edit(&self.text_edit)
            || crate::text_add::blocks_edit(&self.text_edit, self.text_draft_committing))
            && !matches!(&operation, EditOperation::ReadTextLines { .. })
        {
            // D64: bản sửa khác sẽ đóng khung và mất chữ đang gõ. Ghi hoặc hủy khung trước.
            self.message = Some(i18n::t(crate::text_replace::CLOSE_BEFORE_EDIT_KEY));
            cx.notify();
            return;
        }
        self.draw_gesture = None;
        if self.bookmark_draft.is_some()
            && !matches!(&operation, EditOperation::SetBookmarks { .. })
        {
            self.message = Some(i18n::t("bookmarks.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.notes_open
            && !matches!(
                &operation,
                EditOperation::ReadNotes { .. } | EditOperation::NoteMutation { .. }
            )
        {
            self.message = Some(i18n::t("notes.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.links_open
            && !matches!(
                &operation,
                EditOperation::ReadLinks { .. } | EditOperation::LinkMutation { .. }
            )
        {
            self.message = Some(i18n::t("links.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.layers_open
            && !matches!(
                &operation,
                EditOperation::ReadLayers { .. }
                    | EditOperation::LayerMutation { .. }
                    | EditOperation::ViewByType { .. }
            )
        {
            self.message = Some(i18n::t("layers.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.forms_open
            && !matches!(
                &operation,
                EditOperation::ReadForms { .. }
                    | EditOperation::FillForms { .. }
                    | EditOperation::AddFormFields { .. }
                    | EditOperation::FlattenForms { .. }
            )
        {
            self.message = Some(i18n::t("forms.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.image_adjust_open
            && !matches!(
                &operation,
                EditOperation::DrawShape {
                    op_id: "content.adjustImage",
                    ..
                }
            )
        {
            self.message = Some(i18n::t("objects.image.closeBeforeEdit"));
            cx.notify();
            return;
        }
        if self.tab_closing {
            self.abort_close_after_save();
            self.message = Some(i18n::t("editor.sessionClosing"));
            cx.notify();
            return;
        }
        if self.operation_pending {
            self.abort_close_after_save();
            return;
        }
        if self.switch_rx.is_some() {
            self.abort_close_after_save();
            self.message = Some(i18n::t("editor.sessionClosing"));
            cx.notify();
            return;
        }
        if self.edit_blocked {
            self.abort_close_after_save();
            self.message = Some(i18n::t("editor.reloadRequired"));
            cx.notify();
            return;
        }
        match &operation {
            EditOperation::SetBookmarks {
                base_doc,
                base_path,
                base_generation,
                ..
            } if self.doc != Some(*base_doc)
                || self.doc_path.as_ref() != Some(base_path)
                || self.document_generation != *base_generation =>
            {
                self.message = Some(i18n::t("bookmarks.staleDraft"));
                cx.notify();
                return;
            }
            EditOperation::Undo if self.session_id.is_none() || !self.can_undo => {
                self.message = Some(i18n::t("editor.nothingToUndo"));
                cx.notify();
                return;
            }
            EditOperation::Redo if self.session_id.is_none() || !self.can_redo => {
                self.message = Some(i18n::t("editor.nothingToRedo"));
                cx.notify();
                return;
            }
            EditOperation::Save(_) if self.session_id.is_none() => {
                self.abort_close_after_save();
                self.message = Some(i18n::t("editor.nothingToSave"));
                cx.notify();
                return;
            }
            _ => {}
        }
        let Some(supervisor) = self.supervisor.clone() else {
            self.abort_close_after_save();
            self.message = Some(i18n::t("editor.coreUnavailable"));
            cx.notify();
            return;
        };
        let source_and_guard = self
            .source_path
            .clone()
            .zip(self.source_fingerprint.clone());
        if self.session_id.is_none() && source_and_guard.is_none() {
            self.abort_close_after_save();
            self.message = Some(i18n::t("editor.coreUnavailable"));
            cx.notify();
            return;
        }
        self.operation_pending = true;
        self.forms_close_on_apply = matches!(
            &operation,
            EditOperation::FillForms {
                close_dialog: true,
                ..
            }
        );
        let generation = self.document_generation;
        let page_count = self.page_sizes.len();
        let render_handle = self.handle.clone();
        let existing_session = self.session_id.clone();
        let password = self.source_password.clone();
        let bookmark_read = match &operation {
            EditOperation::ReadBookmarks { ticket, doc, path } => {
                Some((*ticket, *doc, path.clone()))
            }
            _ => None,
        };
        let notes_read = match &operation {
            EditOperation::ReadNotes { ticket, doc, path } => Some((*ticket, *doc, path.clone())),
            _ => None,
        };
        let links_read = match &operation {
            EditOperation::ReadLinks { ticket, doc, path } => Some((*ticket, *doc, path.clone())),
            _ => None,
        };
        let layers_read = match &operation {
            EditOperation::ReadLayers { ticket, doc, path } => Some((*ticket, *doc, path.clone())),
            _ => None,
        };
        let is_layer_mutation = matches!(&operation, EditOperation::LayerMutation { .. });
        let is_form_mutation = matches!(
            &operation,
            EditOperation::FillForms { .. }
                | EditOperation::AddFormFields { .. }
                | EditOperation::FlattenForms { .. }
        );
        let refresh_forms = matches!(
            &operation,
            EditOperation::AddFormFields { .. } | EditOperation::FlattenForms { .. }
        ) || (self.forms_open
            && matches!(
                &operation,
                EditOperation::FillForms {
                    close_dialog: false,
                    ..
                } | EditOperation::Undo
                    | EditOperation::Redo
            ));
        let view_by_type_kinds = match &operation {
            EditOperation::ViewByType { kinds, .. } => Some(kinds.clone()),
            _ => None,
        };
        let object_hit = match &operation {
            EditOperation::HitObject {
                page_index,
                skip_text,
                ..
            } => Some((*page_index, *skip_text)),
            _ => None,
        };
        let text_lines_read = match &operation {
            EditOperation::ReadTextLines { page_index } => Some(*page_index),
            _ => None,
        };
        let refresh_notes = matches!(&operation, EditOperation::NoteMutation { .. });
        let refresh_links = matches!(&operation, EditOperation::LinkMutation { .. })
            || ((self.links_open || self.links_loaded)
                && matches!(&operation, EditOperation::Undo | EditOperation::Redo));
        let refresh_layers = is_layer_mutation
            || ((self.layers_open || self.layers_loaded)
                && matches!(&operation, EditOperation::Undo | EditOperation::Redo));
        let (tx, rx) = channel();
        self.operation_rx = Some(rx);
        std::thread::spawn(move || {
            let mut active_session_id = existing_session.clone();
            let mut refresh_required = false;
            let result = (|| {
                let sup = supervisor
                    .lock()
                    .map_err(|_| "Không khóa được lõi".to_string())?;
                let session_id = if let Some(id) = existing_session {
                    id
                } else {
                    let Some((source, guard)) = source_and_guard.as_ref() else {
                        return Err(i18n::t("editor.coreUnavailable"));
                    };
                    match crate::session::open(&sup, source, guard, password.as_ref()) {
                        Ok(opened) => opened.session_id,
                        Err(crate::session::OpenError::SourceChanged(v)) => {
                            let _ = tx.send(OperationResult::SourceChanged {
                                generation,
                                verdict: v,
                            });
                            return Ok(());
                        }
                        Err(crate::session::OpenError::Core { kind }) => {
                            return Err(i18n::t(&chef_rpc::errors::message_key(&kind)));
                        }
                        Err(crate::session::OpenError::Unavailable(_)) => {
                            return Err(i18n::t("editor.coreUnavailable"));
                        }
                    }
                };
                active_session_id = Some(session_id.clone());
                let is_save = matches!(&operation, EditOperation::Save(_));
                let extract_requested_path = match &operation {
                    EditOperation::Extract { output_path, .. } => Some(output_path.clone()),
                    _ => None,
                };
                let post_selection = match &operation {
                    EditOperation::Delete { pages, .. } => {
                        PostSelection::AfterDelete(pages.clone())
                    }
                    EditOperation::Duplicate { pages } => {
                        PostSelection::AfterDuplicate(pages.clone())
                    }
                    EditOperation::InsertBlank { at, count } => PostSelection::AfterInsert {
                        at: *at,
                        count: *count,
                    },
                    EditOperation::InsertFromFile { at, .. } => {
                        PostSelection::AfterInsert { at: *at, count: 1 }
                    }
                    EditOperation::Replace { pages, .. } => {
                        PostSelection::AfterReplace(pages.clone())
                    }
                    EditOperation::Reorder { selected_after, .. } => {
                        PostSelection::AfterReorder(selected_after.clone())
                    }
                    _ => PostSelection::Keep,
                };
                let reply = match operation {
                    EditOperation::Rotate { pages, angle } => {
                        let typed = page_ops::rotate_params(&pages, angle)?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.rotate", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::Delete { pages, page_count } => {
                        let typed =
                            page_ops::delete_params(&pages, page_count).map_err(
                                |err| match err {
                                    DeleteReject::CannotDeleteAll => {
                                        i18n::t("pages.cannotDeleteAll")
                                    }
                                    DeleteReject::EmptySelection | DeleteReject::OutOfRange => {
                                        i18n::t("errors.INVALID_PARAMS")
                                    }
                                },
                            )?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.delete", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::Duplicate { pages } => {
                        let typed = page_ops::duplicate_params(&pages)?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.duplicate", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::Extract { pages, output_path } => {
                        let typed = page_ops::extract_params(&pages, &output_path)?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.extract", &session_id, &params, false)
                            .map_err(|(msg, _)| msg)?
                    }
                    EditOperation::InsertBlank { at, count } => {
                        let typed = page_ops::insert_blank_params(at, page_count, count)
                            .map_err(|_| i18n::t("errors.INVALID_PARAMS"))?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.insertBlank", &session_id, &params, true)
                            .map_err(|(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            })?
                    }
                    EditOperation::InsertFromFile { at, path } => {
                        let typed = page_ops::insert_from_file_params(at, page_count, &path, None)
                            .map_err(|_| i18n::t("errors.INVALID_PARAMS"))?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.insertFromFile", &session_id, &params, true)
                            .map_err(|(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            })?
                    }
                    EditOperation::Replace { pages, path } => {
                        let typed = page_ops::replace_params(&pages, page_count, &path, None)
                            .map_err(|_| i18n::t("errors.INVALID_PARAMS"))?;
                        let params = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
                        run_session_job(sup, "page.replace", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::Reorder { order, .. } => {
                        let params = serde_json::json!({ "order": order });
                        run_session_job(sup, "page.reorder", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::ReadBookmarks { .. } => run_session_job(
                        sup,
                        "bookmarks.get",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::ReadNotes { .. } => run_session_job(
                        sup,
                        "annots.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::HitObject {
                        page_index, point, ..
                    } => run_session_job(
                        sup,
                        "content.hitTest",
                        &session_id,
                        &crate::objects::hit_params(page_index, point),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::ReadTextLines { page_index } => run_session_job(
                        sup,
                        "text.getLines",
                        &session_id,
                        &serde_json::json!({ "pageIndex": page_index }),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::NoteMutation { op_id, params } => {
                        run_session_job(sup, op_id, &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::ReadLinks { .. } => run_session_job(
                        sup,
                        "links.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::LinkMutation { op_id, params } => {
                        run_session_job(sup, op_id, &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::ReadLayers { .. } => run_session_job(
                        sup,
                        "layers.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    )
                    .map_err(|(msg, refresh)| {
                        refresh_required = refresh;
                        msg
                    })?,
                    EditOperation::LayerMutation { op_id, params } => {
                        run_session_job(sup, op_id, &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::ReadForms { ticket, doc, path } => {
                        let list_reply = run_session_job(
                            sup,
                            "forms.list",
                            &session_id,
                            &serde_json::json!({}),
                            false,
                        )
                        .map_err(|(msg, refresh)| {
                            refresh_required = refresh;
                            msg
                        })?;
                        let sup_vals = supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?;
                        let values_reply = run_session_job(
                            sup_vals,
                            "forms.getValues",
                            &session_id,
                            &serde_json::json!({}),
                            false,
                        )
                        .map_err(|(msg, refresh)| {
                            refresh_required = refresh;
                            msg
                        })?;
                        let data = crate::forms_fill::forms_from_replies(
                            &list_reply,
                            Some(&values_reply),
                        )?;
                        let state = values_reply
                            .get("state")
                            .or_else(|| list_reply.get("state"))
                            .cloned()
                            .unwrap_or_else(|| list_reply.clone());
                        let SessionFlags {
                            can_undo,
                            can_redo,
                            dirty,
                        } = SessionFlags::read(&state);
                        let _ = tx.send(OperationResult::FormsLoaded {
                            generation,
                            doc,
                            path,
                            ticket,
                            session_id,
                            data,
                            can_undo,
                            can_redo,
                            dirty,
                        });
                        return Ok(());
                    }
                    EditOperation::FillForms { params, .. } => {
                        run_session_job(sup, "forms.fill", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::AddFormFields {
                        field_name,
                        params_list,
                    } => {
                        drop(sup);
                        let total = params_list.len();
                        let mut last_reply: Option<serde_json::Value> = None;
                        let mut changed_all = false;
                        let mut changed_pages_set = std::collections::BTreeSet::new();
                        for (idx, params) in params_list.iter().enumerate() {
                            let sup_step = supervisor
                                .lock()
                                .map_err(|_| "Không khóa được lõi".to_string())?;
                            match run_session_job(
                                sup_step,
                                "forms.addField",
                                &session_id,
                                params,
                                true,
                            ) {
                                Ok(step_reply) => {
                                    if let Some(arr) = step_reply
                                        .get("changedPages")
                                        .and_then(serde_json::Value::as_array)
                                    {
                                        for item in arr {
                                            if let Some(p) = item.as_u64() {
                                                changed_pages_set.insert(p);
                                            }
                                        }
                                    } else {
                                        changed_all = true;
                                    }
                                    last_reply = Some(step_reply);
                                }
                                Err((msg, refresh)) => {
                                    if total > 1 && idx > 0 {
                                        let rolled_back =
                                            crate::forms_create::build_remove_field_params(
                                                &field_name,
                                            )
                                            .ok()
                                            .and_then(|remove_params| {
                                                supervisor.lock().ok().and_then(|sup_rb| {
                                                    run_session_job(
                                                        sup_rb,
                                                        "forms.remove",
                                                        &session_id,
                                                        &remove_params,
                                                        true,
                                                    )
                                                    .ok()
                                                })
                                            })
                                            .is_some();
                                        refresh_required = false;
                                        let key = if rolled_back {
                                            "forms.radioCreateFailed"
                                        } else {
                                            "forms.radioRollbackFailed"
                                        };
                                        return Err(i18n::t_with(
                                            key,
                                            &[
                                                ("completed", &idx.to_string()),
                                                ("total", &total.to_string()),
                                            ],
                                        ));
                                    }
                                    refresh_required |= refresh;
                                    return Err(msg);
                                }
                            }
                        }
                        let mut combined =
                            last_reply.ok_or_else(|| i18n::t("editor.operationFailed"))?;
                        if let Some(obj) = combined.as_object_mut() {
                            let merged_pages: Vec<u64> = changed_pages_set.into_iter().collect();
                            if changed_all || merged_pages.is_empty() {
                                obj.insert(
                                    "changedPages".into(),
                                    serde_json::Value::String("all".into()),
                                );
                            } else {
                                obj.insert("changedPages".into(), serde_json::json!(merged_pages));
                            }
                        }
                        combined
                    }
                    EditOperation::FlattenForms {
                        fill_params,
                        flatten_params,
                    } => {
                        drop(sup);
                        let mut changed_all = false;
                        let mut changed_pages_set = std::collections::BTreeSet::new();
                        let mut did_fill = false;
                        if let Some(params) = fill_params {
                            let sup_fill = supervisor
                                .lock()
                                .map_err(|_| "Không khóa được lõi".to_string())?;
                            let fill_reply =
                                run_session_job(sup_fill, "forms.fill", &session_id, &params, true)
                                    .map_err(|(msg, refresh)| {
                                        refresh_required = refresh;
                                        msg
                                    })?;
                            did_fill = true;
                            if let Some(arr) = fill_reply
                                .get("changedPages")
                                .and_then(serde_json::Value::as_array)
                            {
                                for item in arr {
                                    if let Some(p) = item.as_u64() {
                                        changed_pages_set.insert(p);
                                    }
                                }
                            } else {
                                changed_all = true;
                            }
                        }
                        let sup_flat = supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?;
                        let mut reply = run_session_job(
                            sup_flat,
                            "forms.flatten",
                            &session_id,
                            &flatten_params,
                            true,
                        )
                        .map_err(|(msg, refresh)| {
                            refresh_required = refresh || did_fill;
                            msg
                        })?;
                        if let Some(arr) = reply
                            .get("changedPages")
                            .and_then(serde_json::Value::as_array)
                        {
                            for item in arr {
                                if let Some(p) = item.as_u64() {
                                    changed_pages_set.insert(p);
                                }
                            }
                        } else {
                            changed_all = true;
                        }
                        if let Some(obj) = reply.as_object_mut() {
                            let merged_pages: Vec<u64> = changed_pages_set.into_iter().collect();
                            if changed_all || merged_pages.is_empty() {
                                obj.insert(
                                    "changedPages".into(),
                                    serde_json::Value::String("all".into()),
                                );
                            } else {
                                obj.insert("changedPages".into(), serde_json::json!(merged_pages));
                            }
                        }
                        reply
                    }
                    EditOperation::ViewByType { page_index, kinds } => {
                        let params = crate::layers::view_by_type_params(page_index, &kinds);
                        run_session_job(sup, "content.viewByType", &session_id, &params, false)
                            .map_err(|(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            })?
                    }
                    EditOperation::SetBookmarks { tree, .. } => {
                        let params = crate::bookmarks::set_params(tree);
                        run_session_job(sup, "bookmarks.set", &session_id, &params, true).map_err(
                            |(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            },
                        )?
                    }
                    EditOperation::Markup { params } => {
                        run_session_job(sup, "annots.addTextMarkup", &session_id, &params, true)
                            .map_err(|(msg, refresh)| {
                                refresh_required = refresh;
                                msg
                            })?
                    }
                    EditOperation::DrawShape { op_id, params } => {
                        let result = run_session_job(sup, op_id, &session_id, &params, true);
                        // Ảnh thư viện đã giải mã chỉ sống đến khi lệnh ký chạy xong.
                        crate::sign_dialogs::discard_picked_image(&params);
                        result.map_err(|(msg, refresh)| {
                            refresh_required = refresh;
                            msg
                        })?
                    }
                    EditOperation::MarkupColor {
                        kind,
                        pages,
                        color_rgba,
                    } => {
                        drop(sup);
                        let mut ids = Vec::new();
                        for (page_index, rects) in pages {
                            let list_params = serde_json::json!({ "pageIndex": page_index });
                            let listed = run_session_job(
                                supervisor
                                    .lock()
                                    .map_err(|_| "Không khóa được lõi".to_string())?,
                                "annots.list",
                                &session_id,
                                &list_params,
                                false,
                            )
                            .map_err(|(msg, _)| msg)?;
                            ids.extend(
                                crate::annots::matching_markup_ids(
                                    &listed, page_index, kind, &rects,
                                )
                                .ok_or_else(|| i18n::t("annots.markupNotFound"))?,
                            );
                        }
                        let params = crate::annots::update_markup_color_params(&ids, color_rgba)?;
                        run_session_job(
                            supervisor
                                .lock()
                                .map_err(|_| "Không khóa được lõi".to_string())?,
                            "annots.update",
                            &session_id,
                            &params,
                            true,
                        )
                        .map_err(|(msg, refresh)| {
                            refresh_required = refresh;
                            msg
                        })?
                    }
                    EditOperation::Undo => {
                        let res = chef_rpc::ops::undo(&sup, &session_id).map_err(|error| {
                            refresh_required = edit_error_needs_reload(&error);
                            call_error_text(error)
                        });
                        drop(sup);
                        res?
                    }
                    EditOperation::Redo => {
                        let res = chef_rpc::ops::redo(&sup, &session_id).map_err(|error| {
                            refresh_required = edit_error_needs_reload(&error);
                            call_error_text(error)
                        });
                        drop(sup);
                        res?
                    }
                    EditOperation::Save(path) => {
                        let res = chef_rpc::ops::save(&sup, &session_id, path.as_deref())
                            .map_err(call_error_text);
                        drop(sup);
                        res?
                    }
                };
                if let Some((ticket, doc, path)) = bookmark_read {
                    let tree = crate::bookmarks::tree_from_reply(&reply)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::BookmarksLoaded {
                        generation,
                        doc,
                        path,
                        ticket,
                        session_id,
                        tree,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some(page_index) = text_lines_read {
                    let data = reply.get("data").cloned().unwrap_or_else(|| reply.clone());
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::TextLines {
                        generation,
                        session_id,
                        page_index,
                        data,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some((page_index, skip_text)) = object_hit {
                    let reply = if skip_text {
                        crate::objects::skip_text_objects(&reply)
                    } else {
                        reply
                    };
                    let selection = crate::objects::selection_from_reply(&reply, page_index)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::ObjectHit {
                        generation,
                        session_id,
                        selection,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some((ticket, doc, path)) = notes_read {
                    let notes = crate::notes::notes_from_reply(&reply)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::NotesLoaded {
                        generation,
                        doc,
                        path,
                        ticket,
                        session_id,
                        notes,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some((ticket, doc, path)) = links_read {
                    let links = crate::links::links_from_reply(&reply)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::LinksLoaded {
                        generation,
                        doc,
                        path,
                        ticket,
                        session_id,
                        links,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some((ticket, doc, path)) = layers_read {
                    let layers = crate::layers::layers_from_reply(&reply)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::LayersLoaded {
                        generation,
                        doc,
                        path,
                        ticket,
                        session_id,
                        layers,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some(active_kinds) = view_by_type_kinds {
                    let data = crate::layers::type_filter_from_reply(&reply, &active_kinds)?;
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::TypeFilterLoaded {
                        generation,
                        session_id,
                        data,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if let Some(requested_path) = extract_requested_path {
                    let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                    let output_path = reply
                        .get("outputs")
                        .and_then(serde_json::Value::as_array)
                        .and_then(|items| items.first())
                        .and_then(serde_json::Value::as_str)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from(requested_path));
                    let warnings = reply
                        .get("warnings")
                        .and_then(serde_json::Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&state);
                    let _ = tx.send(OperationResult::Extracted {
                        generation,
                        session_id,
                        output_path,
                        warnings,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                if is_save {
                    let path = reply
                        .get("sourcePath")
                        .and_then(serde_json::Value::as_str)
                        .map(PathBuf::from);
                    let warnings = reply
                        .get("warnings")
                        .and_then(serde_json::Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let SessionFlags {
                        can_undo,
                        can_redo,
                        dirty,
                    } = SessionFlags::read(&reply);
                    let _ = tx.send(OperationResult::Saved {
                        generation,
                        session_id,
                        path,
                        warnings,
                        can_undo,
                        can_redo,
                        dirty,
                    });
                    return Ok(());
                }
                // The core has committed the edit: a later failure (loading the revision) must
                // force a state reload before the next edit.
                refresh_required = reload::requires_revision_reconciliation(
                    reload::MutationKind::RevisionEdit,
                    reload::MutationOutcome::Committed,
                );
                let state = reply.get("state").cloned().unwrap_or_else(|| reply.clone());
                let revision_path = state
                    .get("revisionPath")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from)
                    .ok_or_else(|| i18n::t("editor.revisionMissing"))?;
                let (doc, sizes) = load_revision(&render_handle, revision_path.clone())?;
                let mut changed = reply.get("changedPages").cloned();
                if is_layer_mutation
                    || (is_form_mutation
                        && changed
                            .as_ref()
                            .and_then(serde_json::Value::as_array)
                            .is_none_or(Vec::is_empty))
                {
                    changed = Some(serde_json::Value::String("all".into()));
                }
                let SessionFlags {
                    can_undo,
                    can_redo,
                    dirty,
                } = SessionFlags::read(&state);
                let notes = if refresh_notes {
                    let listed = match run_session_job(
                        supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?,
                        "annots.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    ) {
                        Ok(listed) => listed,
                        Err((message, refresh)) => {
                            refresh_required |= refresh;
                            close_render_doc_handle(&render_handle, doc);
                            return Err(message);
                        }
                    };
                    match crate::notes::notes_from_reply(&listed) {
                        Ok(notes) => Some(notes),
                        Err(error) => {
                            close_render_doc_handle(&render_handle, doc);
                            return Err(error);
                        }
                    }
                } else {
                    None
                };
                let links = if refresh_links {
                    let listed = match run_session_job(
                        supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?,
                        "links.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    ) {
                        Ok(listed) => listed,
                        Err((message, refresh)) => {
                            refresh_required |= refresh;
                            close_render_doc_handle(&render_handle, doc);
                            return Err(message);
                        }
                    };
                    match crate::links::links_from_reply(&listed) {
                        Ok(links) => Some(links),
                        Err(error) => {
                            close_render_doc_handle(&render_handle, doc);
                            return Err(error);
                        }
                    }
                } else {
                    None
                };
                let layers = if refresh_layers {
                    let listed = match run_session_job(
                        supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?,
                        "layers.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    ) {
                        Ok(listed) => listed,
                        Err((message, refresh)) => {
                            refresh_required |= refresh;
                            close_render_doc_handle(&render_handle, doc);
                            return Err(message);
                        }
                    };
                    match crate::layers::layers_from_reply(&listed) {
                        Ok(layers) => Some(layers),
                        Err(error) => {
                            close_render_doc_handle(&render_handle, doc);
                            return Err(error);
                        }
                    }
                } else {
                    None
                };
                let forms = if refresh_forms {
                    let listed = match run_session_job(
                        supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?,
                        "forms.list",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    ) {
                        Ok(listed) => listed,
                        Err((message, refresh)) => {
                            refresh_required |= refresh;
                            close_render_doc_handle(&render_handle, doc);
                            return Err(message);
                        }
                    };
                    let values = match run_session_job(
                        supervisor
                            .lock()
                            .map_err(|_| "Không khóa được lõi".to_string())?,
                        "forms.getValues",
                        &session_id,
                        &serde_json::json!({}),
                        false,
                    ) {
                        Ok(values) => values,
                        Err((message, refresh)) => {
                            refresh_required |= refresh;
                            close_render_doc_handle(&render_handle, doc);
                            return Err(message);
                        }
                    };
                    match crate::forms_fill::forms_from_replies(&listed, Some(&values)) {
                        Ok(data) => Some(data),
                        Err(error) => {
                            close_render_doc_handle(&render_handle, doc);
                            return Err(error);
                        }
                    }
                } else {
                    None
                };
                let applied = OperationResult::Applied {
                    generation,
                    session_id,
                    path: revision_path,
                    doc,
                    sizes,
                    changed_pages: changed,
                    post_selection,
                    notes,
                    links,
                    layers,
                    forms,
                    can_undo,
                    can_redo,
                    dirty,
                    note: reply.get("data").and_then(|data| {
                        crate::op_dialog::friendly_lines("stamp.seam", data)
                            .map(|lines| crate::op_dialog::joined_note(&lines))
                            // Thay font, ký tự thiếu, chữ tràn của một đoạn vừa ghi: báo một lần (R7.06).
                            .or_else(|| crate::font_fallback::applied_note(data))
                            // Tìm và thay: số chỗ đã thay trên bao nhiêu trang (R7.10).
                            .or_else(|| crate::find_replace_model::applied_note(data))
                    }),
                };
                if let Err(std::sync::mpsc::SendError(OperationResult::Applied { doc, .. })) =
                    tx.send(applied)
                {
                    close_render_doc_handle(&render_handle, doc);
                }
                Ok(())
            })();
            if let Err(message) = result {
                let _ = tx.send(OperationResult::Failed {
                    generation,
                    session_id: active_session_id,
                    message,
                    refresh_required,
                });
            }
        });
        cx.notify();
    }

    fn open_bookmarks_editor(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("bookmarks.noDocument"));
            cx.notify();
            return;
        };
        self.bookmark_ticket = self.bookmark_ticket.wrapping_add(1);
        self.bookmark_draft = None;
        self.begin_edit(
            EditOperation::ReadBookmarks {
                ticket: self.bookmark_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn close_bookmarks_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bookmark_ticket = self.bookmark_ticket.wrapping_add(1);
        self.bookmark_draft = None;
        self.bookmark_drag_target = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_links_editor(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("links.noDocument"));
            cx.notify();
            return;
        };
        self.links_ticket = self.links_ticket.wrapping_add(1);
        self.links_open = false;
        self.link_form_mode = None;
        self.message = None;
        self.begin_edit(
            EditOperation::ReadLinks {
                ticket: self.links_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn close_links_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.links_ticket = self.links_ticket.wrapping_add(1);
        self.links_open = false;
        self.link_form_mode = None;
        self.message = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn select_link(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.links.iter().find(|link| link.id == id).cloned() else {
            return;
        };
        self.link_form_mode = Some(crate::links::LinkFormMode::Edit(link.id));
        self.link_kind = if link.kind == "page" {
            crate::links::LinkTargetKind::Page
        } else {
            crate::links::LinkTargetKind::Uri
        };
        let target_text = match self.link_kind {
            crate::links::LinkTargetKind::Uri => link.target_uri.unwrap_or_default(),
            crate::links::LinkTargetKind::Page => link
                .target_page
                .map_or_else(String::new, |page| (page + 1).to_string()),
        };
        self.link_target_input
            .update(cx, |input, cx| input.set_text(&target_text, cx));
        self.message = None;
        let focus = self.link_target_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn begin_add_link_form(&mut self, cx: &mut Context<Self>) {
        let page_index = self.target_pages().first().copied().unwrap_or(0);
        let (width, height) = self
            .page_sizes
            .get(page_index)
            .copied()
            .unwrap_or((612.0, 792.0));
        let offset = (self
            .links
            .iter()
            .filter(|link| link.page_index == page_index)
            .count()
            % 8) as f32
            * 50.0;
        let left = 72.0_f32.min((width - 40.0).max(0.0));
        let top = (120.0 + offset).min((height - 40.0).max(0.0));
        let right = (left + 200.0).min(width.max(left + 10.0));
        let bottom = (top + 40.0).min(height.max(top + 10.0));
        self.link_form_mode = Some(crate::links::LinkFormMode::Add {
            page_index,
            rect: [left, top, right, bottom],
        });
        self.link_target_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.message = None;
        cx.notify();
    }

    fn toggle_link_kind(&mut self, cx: &mut Context<Self>) {
        self.link_kind = match self.link_kind {
            crate::links::LinkTargetKind::Uri => crate::links::LinkTargetKind::Page,
            crate::links::LinkTargetKind::Page => crate::links::LinkTargetKind::Uri,
        };
        self.message = None;
        cx.notify();
    }

    fn apply_link_form(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.links_ticket == 0 {
            return;
        }
        let Some(mode) = self.link_form_mode.clone() else {
            self.message = Some(i18n::t("links.chooseAction"));
            cx.notify();
            return;
        };
        let value = self.link_target_input.read(cx).text().to_owned();
        let page_count = self.page_sizes.len();
        let operation = match mode {
            crate::links::LinkFormMode::Add { page_index, rect } => {
                crate::links::add_link_params(page_index, rect, self.link_kind, &value, page_count)
                    .map(|params| ("links.add", params))
            }
            crate::links::LinkFormMode::Edit(id) => {
                crate::links::update_link_params(&id, self.link_kind, &value, page_count)
                    .map(|params| ("links.update", params))
            }
        };
        match operation {
            Ok((op_id, params)) => {
                self.link_form_mode = None;
                self.begin_edit(EditOperation::LinkMutation { op_id, params }, cx);
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn remove_selected_link(&mut self, cx: &mut Context<Self>) {
        let Some(crate::links::LinkFormMode::Edit(id)) = self.link_form_mode.clone() else {
            return;
        };
        match crate::links::remove_link_params(&id) {
            Ok(params) => {
                self.link_form_mode = None;
                self.begin_edit(
                    EditOperation::LinkMutation {
                        op_id: "links.remove",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn open_layers_panel(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("layers.noDocument"));
            cx.notify();
            return;
        };
        self.layers_ticket = self.layers_ticket.wrapping_add(1);
        self.layers_open = false;
        self.message = None;
        self.begin_edit(
            EditOperation::ReadLayers {
                ticket: self.layers_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn close_layers_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers_ticket = self.layers_ticket.wrapping_add(1);
        self.layers_open = false;
        self.message = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn select_layer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layer) = self.layers.iter().find(|layer| layer.id == id).cloned() else {
            return;
        };
        self.layer_selected = Some(layer.id);
        self.layer_name_input
            .update(cx, |input, cx| input.set_text(&layer.name, cx));
        self.message = None;
        let focus = self.layer_name_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn toggle_layer_visibility(&mut self, id: &str, visible: bool, cx: &mut Context<Self>) {
        if self
            .layers
            .iter()
            .any(|layer| layer.id == id && layer.locked)
        {
            self.message = Some(i18n::t("layers.locked"));
            cx.notify();
            return;
        }
        self.layer_selected = Some(id.to_string());
        let params = crate::layers::set_visibility_params(id, visible);
        self.begin_edit(
            EditOperation::LayerMutation {
                op_id: "layers.setVisibility",
                params,
            },
            cx,
        );
    }

    fn rename_selected_layer(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.layers_ticket == 0 {
            return;
        }
        let Some(id) = self.layer_selected.clone() else {
            return;
        };
        let name = self.layer_name_input.read(cx).text().to_owned();
        match crate::layers::rename_params(&id, &name) {
            Ok(params) => {
                self.begin_edit(
                    EditOperation::LayerMutation {
                        op_id: "layers.rename",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn remove_selected_layer(&mut self, delete_content: bool, cx: &mut Context<Self>) {
        if self.operation_pending {
            return;
        }
        let Some(id) = self.layer_selected.clone() else {
            return;
        };
        let params = crate::layers::remove_params(&id, delete_content);
        self.begin_edit(
            EditOperation::LayerMutation {
                op_id: "layers.remove",
                params,
            },
            cx,
        );
    }

    fn flatten_all_layers(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.layers.is_empty() {
            return;
        }
        self.begin_edit(
            EditOperation::LayerMutation {
                op_id: "layers.flatten",
                params: crate::layers::flatten_params(),
            },
            cx,
        );
    }

    fn toggle_type_filter(&mut self, kind: &str, cx: &mut Context<Self>) {
        if self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.doc.is_none()
        {
            return;
        }
        self.type_filter_kinds = crate::layers::toggle_kind(&self.type_filter_kinds, kind);
        if self.type_filter_kinds.is_empty() {
            self.type_filter_data = None;
            cx.notify();
            return;
        }
        let page_index = self.current_page_index();
        self.begin_edit(
            EditOperation::ViewByType {
                page_index,
                kinds: self.type_filter_kinds.clone(),
            },
            cx,
        );
    }

    fn open_forms_dialog(&mut self, focus_field: Option<String>, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("forms.empty"));
            cx.notify();
            return;
        };
        self.forms_ticket = self.forms_ticket.wrapping_add(1);
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.forms_create_pending = None;
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_flatten_confirm = false;
        self.forms_draft = None;
        self.forms_controls.clear();
        self.forms_focus_field = focus_field;
        self.forms_focus_pending = false;
        self.message = None;
        self.begin_edit(
            EditOperation::ReadForms {
                ticket: self.forms_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn close_forms_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forms_ticket = self.forms_ticket.wrapping_add(1);
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_draft = None;
        self.forms_controls.clear();
        self.forms_focus_field = None;
        self.forms_focus_pending = false;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.forms_create_pending = None;
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_flatten_confirm = false;
        self.message = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn existing_form_field_names(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut names = Vec::new();
        if let Some(draft) = self.forms_draft.as_ref() {
            for field in &draft.doc.fields {
                if seen.insert(field.name.clone()) {
                    names.push(field.name.clone());
                }
            }
        }
        for widgets in self.form_widgets.values() {
            for widget in widgets {
                if !widget.name.is_empty() && seen.insert(widget.name.clone()) {
                    names.push(widget.name.clone());
                }
            }
        }
        names
    }

    fn begin_form_draw_mode(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            cx.notify();
            return;
        }
        if self.doc.is_none() {
            self.message = Some(i18n::t("forms.empty"));
            cx.notify();
            return;
        }
        self.forms_ticket = self.forms_ticket.wrapping_add(1);
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_flatten_confirm = false;
        self.forms_create_pending = None;
        self.forms_drawing = true;
        self.forms_draw_drag = None;
        self.draw_tool = None;
        self.draw_gesture = None;
        self.insert_image = None;
        self.insert_image_drag = None;
        self.object_mode = false;
        crate::edit_mode::leave(&mut self.text_edit);
        self.object_sel = None;
        self.object_rehit = None;
        self.object_drag = None;
        self.selection = None;
        self.dragging = false;
        self.focused_form_widget = None;
        self.hovered_form_widget = None;
        self.viewer_focus_pending = true;
        self.message = None;
        cx.notify();
    }

    fn open_forms_create_form(
        &mut self,
        pending: crate::forms_create::PendingFormRect,
        cx: &mut Context<Self>,
    ) {
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_create_name_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.forms_create_label_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.forms_create_options_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.forms_create_maxlen_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.forms_flatten_confirm = false;
        self.forms_create_pending = Some(pending);
        self.message = None;
        if self.forms_draft.is_some() && self.session_id.is_some() {
            self.forms_open = true;
            self.forms_focus_pending = true;
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.forms_open = true;
            self.forms_focus_pending = true;
            cx.notify();
            return;
        };
        self.forms_ticket = self.forms_ticket.wrapping_add(1);
        self.forms_open = false;
        self.begin_edit(
            EditOperation::ReadForms {
                ticket: self.forms_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn submit_forms_create(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || !self.forms_open {
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            cx.notify();
            return;
        }
        let Some(pending) = self.forms_create_pending else {
            return;
        };
        let existing = self.existing_form_field_names();
        match crate::forms_create::build_add_field_params(
            &self.forms_create_draft,
            &pending,
            &existing,
        ) {
            Ok(params_list) => {
                let field_name = self.forms_create_draft.name.trim().to_string();
                self.begin_edit(
                    EditOperation::AddFormFields {
                        field_name,
                        params_list,
                    },
                    cx,
                );
            }
            Err(issue) => {
                self.message = Some(i18n::t(issue.i18n_key()));
                cx.notify();
            }
        }
    }

    fn open_forms_flatten_prompt(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            cx.notify();
            return;
        }
        if self.forms_open
            && let Some(draft) = self.forms_draft.as_ref()
        {
            if draft.doc.fields.is_empty() {
                self.message = Some(i18n::t("forms.empty"));
                cx.notify();
                return;
            }
            self.forms_drawing = false;
            self.forms_draw_drag = None;
            self.forms_create_pending = None;
            self.forms_flatten_confirm = true;
            self.forms_focus_pending = true;
            self.message = None;
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("forms.empty"));
            cx.notify();
            return;
        };
        self.forms_ticket = self.forms_ticket.wrapping_add(1);
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.forms_create_pending = None;
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_draft = None;
        self.forms_controls.clear();
        self.forms_focus_field = None;
        self.forms_focus_pending = false;
        self.forms_flatten_confirm = true;
        self.message = None;
        self.begin_edit(
            EditOperation::ReadForms {
                ticket: self.forms_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn cancel_forms_flatten_confirm(&mut self, cx: &mut Context<Self>) {
        self.forms_flatten_confirm = false;
        self.forms_focus_pending = true;
        self.message = None;
        cx.notify();
    }

    fn confirm_forms_flatten(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || !self.forms_open || !self.forms_flatten_confirm {
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            self.forms_flatten_confirm = false;
            cx.notify();
            return;
        }
        let Some(draft) = self.forms_draft.as_ref() else {
            return;
        };
        match crate::forms_flatten::plan_flatten(draft) {
            Ok(plan) => {
                self.begin_edit(
                    EditOperation::FlattenForms {
                        fill_params: plan.fill_params,
                        flatten_params: plan.flatten_params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                self.forms_flatten_confirm = false;
                cx.notify();
            }
        }
    }

    fn rebuild_forms_controls(&mut self, cx: &mut Context<Self>) {
        self.forms_controls.clear();
        let Some(draft) = self.forms_draft.as_ref() else {
            return;
        };
        let fields = draft.doc.fields.clone();
        let control_ids = draft.control_ids.clone();
        for field in fields {
            if !field.can_edit() {
                continue;
            }
            let control_id = control_ids
                .get(&field.name)
                .cloned()
                .unwrap_or_else(|| format!("form-field-{}", field.name));
            let state = match field.kind {
                crate::forms_fill::FormFieldKind::Text
                | crate::forms_fill::FormFieldKind::Multiline
                | crate::forms_fill::FormFieldKind::Comb
                | crate::forms_fill::FormFieldKind::Password => {
                    let initial = field.value.as_text().to_string();
                    let input = cx.new(|cx| TextInput::new(cx, ""));
                    input.update(cx, |input, cx| {
                        if field.kind == crate::forms_fill::FormFieldKind::Password {
                            input.set_secure(true, cx);
                        }
                        input.set_text(&initial, cx);
                    });
                    let field_name = field.name.clone();
                    let sub = cx.subscribe(
                        &input,
                        move |this: &mut Viewer, entity, event: &TextInputEvent, cx| {
                            if matches!(event, TextInputEvent::Changed) {
                                let raw = entity.read(cx).text().to_string();
                                let clamped = this
                                    .forms_draft
                                    .as_mut()
                                    .map(|draft| draft.set_text(&field_name, raw.clone()))
                                    .unwrap_or_else(|| raw.clone());
                                if clamped != raw {
                                    entity.update(cx, |input, cx| input.set_text(&clamped, cx));
                                }
                                cx.notify();
                            }
                        },
                    );
                    FormControlState::Text { input, _sub: sub }
                }
                crate::forms_fill::FormFieldKind::Checkbox => FormControlState::Checkbox {
                    focus: cx.focus_handle(),
                },
                crate::forms_fill::FormFieldKind::Radio => FormControlState::Radio {
                    item_focuses: (0..field.options.len())
                        .map(|_| cx.focus_handle())
                        .collect(),
                },
                crate::forms_fill::FormFieldKind::Dropdown => {
                    FormControlState::Dropdown { control_id }
                }
                crate::forms_fill::FormFieldKind::Listbox => FormControlState::Listbox {
                    item_focuses: (0..field.options.len())
                        .map(|_| cx.focus_handle())
                        .collect(),
                },
                _ => continue,
            };
            self.forms_controls.insert(field.name, state);
        }
    }

    fn apply_forms_dialog(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || !self.forms_open {
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            cx.notify();
            return;
        }
        let Some(draft) = self.forms_draft.as_ref() else {
            return;
        };
        match draft.fill_params() {
            Ok(Some(params)) => {
                self.begin_edit(
                    EditOperation::FillForms {
                        params,
                        close_dialog: true,
                    },
                    cx,
                );
            }
            Ok(None) => {
                self.forms_open = false;
                self.forms_draft = None;
                self.forms_controls.clear();
                self.forms_focus_field = None;
                self.forms_focus_pending = false;
                self.viewer_focus_pending = true;
                self.message = None;
                cx.notify();
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn has_modal_open(&self) -> bool {
        self.forms_open
            || self.links_open
            || self.layers_open
            || self.notes_open
            || self.image_adjust_open
            || self.props_open
            || self.password_open
            || self.bookmark_draft.is_some()
    }

    fn scroll_to_form_widget(&mut self, fw: &FormWidget) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let vh = self.content_height();
        let (_, top, _, _) = self.rect_to_view(
            fw.page_index,
            fw.rect.left,
            fw.rect.top,
            fw.rect.right,
            fw.rect.bottom,
        );
        let page_top = self
            .spread
            .as_ref()
            .and_then(|s| {
                s.page_rect(fw.page_index, (self.viewport.0 - SIDEBAR_WIDTH).max(1.0))
                    .map(|r| r.y)
            })
            .unwrap_or_else(|| layout.page_top(fw.page_index));
        let y = page_top + top * layout.zoom();
        self.scroll_y = self.spread.as_ref().map_or_else(
            || layout.clamp_scroll(y - vh / 3.0, vh),
            |s| s.clamp_scroll(y - vh / 3.0, vh),
        );
    }

    fn step_form_widget_focus(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_modal_open() || !self.form_info.is_some_and(|info| info.form_env_active) {
            return false;
        }
        if self.search.read(cx).focus_handle(cx).is_focused(window)
            || self.zoom_input.read(cx).focus_handle(cx).is_focused(window)
        {
            return false;
        }
        if !self.focus.is_focused(window) && self.focused_form_widget.is_none() {
            return false;
        }
        let ordered = crate::forms_fill::order_editable_widgets(&self.form_widgets);
        let Some(next_id) = crate::forms_fill::next_widget_id(
            &ordered,
            self.focused_form_widget.as_deref(),
            forward,
        ) else {
            return false;
        };
        if let Some(fw) = ordered.iter().find(|w| w.id == next_id) {
            self.scroll_to_form_widget(fw);
        }
        self.focused_form_widget = Some(next_id);
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    fn activate_form_widget(
        &mut self,
        fw: &FormWidget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focused_form_widget = Some(fw.id.clone());
        window.focus(&self.focus, cx);
        if fw.read_only
            || matches!(
                fw.kind,
                WidgetKind::PushButton | WidgetKind::Signature | WidgetKind::Unknown
            )
        {
            cx.notify();
            return;
        }
        if self.document_signed {
            self.message = Some(i18n::t("errors.BLOCKED_BY_SIGNATURE"));
            cx.notify();
            return;
        }
        if fw.kind == WidgetKind::Checkbox {
            let next = !fw.checked.unwrap_or(false);
            match crate::forms_fill::single_field_fill_params(
                &fw.name,
                &crate::forms_fill::FieldValue::Bool(next),
            ) {
                Ok(params) => {
                    self.begin_edit(
                        EditOperation::FillForms {
                            params,
                            close_dialog: false,
                        },
                        cx,
                    );
                }
                Err(error) => {
                    self.message = Some(error);
                    cx.notify();
                }
            }
            return;
        }
        self.open_forms_dialog(Some(fw.name.clone()), cx);
    }

    fn activate_focused_form_widget(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_modal_open() || !self.focus.is_focused(window) {
            return false;
        }
        let Some(target_id) = self.focused_form_widget.clone() else {
            return false;
        };
        let Some(fw) = self
            .form_widgets
            .values()
            .flatten()
            .find(|w| w.id == target_id)
            .cloned()
        else {
            return false;
        };
        self.activate_form_widget(&fw, window, cx);
        true
    }

    fn activate_link(&mut self, link: &crate::links::LinkItem, cx: &mut Context<Self>) {
        match link.kind.as_str() {
            "page" => {
                if let Some(target_page) = link.target_page
                    && target_page < self.page_sizes.len()
                {
                    self.go_to_page(target_page);
                    self.message = None;
                } else {
                    self.message = Some(i18n::t("links.err.PAGE_INVALID"));
                }
            }
            "uri" => {
                let uri = link.target_uri.as_deref().unwrap_or("");
                match crate::links::open_external_url(uri) {
                    Ok(_) => self.message = None,
                    Err(error) => self.message = Some(error),
                }
            }
            _ => {
                self.message = Some(i18n::t("links.err.URI_UNSUPPORTED"));
            }
        }
        cx.notify();
    }

    fn activate_selected_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crate::links::LinkFormMode::Edit(id)) = self.link_form_mode.as_ref() else {
            return;
        };
        let Some(link) = self.links.iter().find(|link| &link.id == id).cloned() else {
            return;
        };
        let is_page = link.kind == "page";
        self.activate_link(&link, cx);
        if is_page {
            self.close_links_editor(window, cx);
        }
    }

    fn open_notes_editor(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            self.message = Some(i18n::t("editor.busy"));
            cx.notify();
            return;
        }
        let (Some(doc), Some(path)) = (self.doc, self.doc_path.clone()) else {
            self.message = Some(i18n::t("notes.noDocument"));
            cx.notify();
            return;
        };
        self.notes_ticket = self.notes_ticket.wrapping_add(1);
        self.notes_open = false;
        self.note_form_mode = None;
        self.begin_edit(
            EditOperation::ReadNotes {
                ticket: self.notes_ticket,
                doc,
                path,
            },
            cx,
        );
    }

    fn close_notes_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notes_ticket = self.notes_ticket.wrapping_add(1);
        self.notes_open = false;
        self.note_form_mode = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn select_note(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.iter().find(|note| note.id == id).cloned() else {
            return;
        };
        self.note_form_mode = Some(crate::notes::FormMode::Edit(note.id));
        self.note_content
            .update(cx, |input, cx| input.set_text(&note.contents, cx));
        self.note_author
            .update(cx, |input, cx| input.set_text(&note.author, cx));
        let focus = self.note_content.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn begin_add_note_form(&mut self, mode: crate::notes::FormMode, cx: &mut Context<Self>) {
        self.note_form_mode = Some(mode);
        self.note_content
            .update(cx, |input, cx| input.set_text("", cx));
        self.note_author
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn begin_reply_form(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.note_form_mode.as_ref().and_then(|mode| match mode {
            crate::notes::FormMode::Edit(id) | crate::notes::FormMode::Reply(id) => {
                Some(id.clone())
            }
            _ => None,
        }) else {
            self.message = Some(i18n::t("notes.selectNoteFirst"));
            cx.notify();
            return;
        };
        self.note_form_mode = Some(crate::notes::FormMode::Reply(id));
        self.note_content
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn apply_note_form(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.notes_ticket == 0 {
            return;
        }
        let Some(mode) = self.note_form_mode.clone() else {
            self.message = Some(i18n::t("notes.chooseAction"));
            cx.notify();
            return;
        };
        let contents = self.note_content.read(cx).text().to_owned();
        let author = self.note_author.read(cx).text().to_owned();
        let page_index = self.target_pages().first().copied().unwrap_or(0);
        let operation = match mode {
            crate::notes::FormMode::AddNote => {
                let (width, height) = self
                    .page_sizes
                    .get(page_index)
                    .copied()
                    .unwrap_or((612.0, 792.0));
                let offset = (self
                    .notes
                    .iter()
                    .filter(|note| note.page_index == page_index)
                    .count()
                    % 8) as f32
                    * 18.0;
                let left = (24.0 + offset).min((width - 24.0).max(0.0));
                let top = (24.0 + offset).min((height - 24.0).max(0.0));
                crate::notes::add_note_params(page_index, left, top, &contents, &author)
                    .map(|params| ("annots.addNote", params))
            }
            crate::notes::FormMode::AddFreeText => {
                let (width, height) = self
                    .page_sizes
                    .get(page_index)
                    .copied()
                    .unwrap_or((612.0, 792.0));
                let left = (width * 0.04).min(24.0);
                let top = (height * 0.04).min(24.0);
                let right = (width - left).min(left + 256.0);
                let bottom = (height - top).min(top + 88.0);
                crate::notes::free_text_params(
                    page_index,
                    [left, top, right, bottom],
                    &contents,
                    &author,
                )
                .map(|params| ("annots.addFreeText", params))
            }
            crate::notes::FormMode::Edit(id) => {
                crate::notes::update_note_params(&id, &contents, &author)
                    .map(|params| ("annots.update", params))
            }
            crate::notes::FormMode::Reply(id) => {
                crate::notes::reply_params(&id, &contents, &author)
                    .map(|params| ("annots.reply", params))
            }
        };
        match operation {
            Ok((op_id, params)) => {
                self.note_form_mode = None;
                self.begin_edit(EditOperation::NoteMutation { op_id, params }, cx);
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn cycle_note_kind(&mut self, cx: &mut Context<Self>) {
        self.note_filter.cycle_kind();
        cx.notify();
    }

    fn cycle_note_author(&mut self, cx: &mut Context<Self>) {
        self.note_filter.cycle_author(&self.notes);
        cx.notify();
    }

    fn flatten_notes(&mut self, cx: &mut Context<Self>) {
        self.note_form_mode = None;
        self.begin_edit(
            EditOperation::NoteMutation {
                op_id: "annots.flatten",
                params: crate::notes_list::flatten_params(),
            },
            cx,
        );
    }

    fn export_notes_csv(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.source_path.clone().or_else(|| self.doc_path.clone()) else {
            return;
        };
        let output = crate::notes_list::csv_output_path(&doc);
        match crate::notes_list::export_csv_params(&output, self.note_filter.kind.as_deref()) {
            Ok(params) => {
                self.note_form_mode = None;
                self.begin_edit(
                    EditOperation::NoteMutation {
                        op_id: "annots.export",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }
    fn mark_note_completed(&mut self, id: &str, cx: &mut Context<Self>) {
        match crate::notes::completed_params(id) {
            Ok(params) => {
                self.note_form_mode = None;
                self.begin_edit(
                    EditOperation::NoteMutation {
                        op_id: "annots.setStatus",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn select_bookmark(&mut self, path: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.bookmark_draft.as_mut() else {
            return;
        };
        let Some(row) = draft.rows().into_iter().find(|row| row.path == path) else {
            return;
        };
        draft.selected_path = Some(path);
        self.bookmark_title
            .update(cx, |input, cx| input.set_text(&row.title, cx));
        let focus = self.bookmark_title.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn add_bookmark(&mut self, cx: &mut Context<Self>) {
        let page = self.target_pages().first().copied();
        let Some(draft) = self.bookmark_draft.as_mut() else {
            return;
        };
        let title = format!(
            "{} {}",
            i18n::t("bookmarks.newTitle"),
            draft.rows().len() + 1
        );
        match crate::bookmarks::add_root(&mut draft.tree, &title, page) {
            Ok(path) => {
                draft.selected_path = Some(path);
                self.bookmark_title
                    .update(cx, |input, cx| input.set_text(&title, cx));
            }
            Err(error) => self.message = Some(error),
        }
        cx.notify();
    }

    fn delete_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.bookmark_draft.as_mut() else {
            return;
        };
        let Some(path) = draft.selected_path.clone() else {
            self.message = Some(i18n::t("bookmarks.selectFirst"));
            cx.notify();
            return;
        };
        if let Err(error) = crate::bookmarks::remove(&mut draft.tree, &path) {
            self.message = Some(error);
            cx.notify();
            return;
        }
        let rows = draft.rows();
        let selected = rows
            .iter()
            .find(|row| row.path == path)
            .or_else(|| rows.last())
            .cloned();
        draft.selected_path = selected.as_ref().map(|row| row.path.clone());
        self.bookmark_title.update(cx, |input, cx| {
            input.set_text(selected.as_ref().map_or("", |row| row.title.as_str()), cx)
        });
        cx.notify();
    }

    fn reorder_bookmark(
        &mut self,
        from: Vec<usize>,
        target: Vec<usize>,
        after: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.bookmark_draft.as_mut() else {
            return;
        };
        match crate::bookmarks::move_relative(&mut draft.tree, &from, &target, after) {
            Ok(path) => {
                let row = draft.rows().into_iter().find(|row| row.path == path);
                draft.selected_path = Some(path);
                self.bookmark_title.update(cx, |input, cx| {
                    input.set_text(row.as_ref().map_or("", |row| row.title.as_str()), cx)
                });
            }
            Err(error) => self.message = Some(error),
        }
        cx.notify();
    }

    fn drop_bookmark(&mut self, drag: &BookmarkDrag, cx: &mut Context<Self>) {
        let target = self.bookmark_drag_target.take();
        if let Some((target, after)) = target {
            self.reorder_bookmark(drag.path.clone(), target, after, cx);
        } else {
            cx.notify();
        }
    }

    fn apply_bookmark_rename(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.bookmark_draft.as_ref() else {
            return;
        };
        if self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.tab_closing
            || self.doc != Some(draft.base_doc)
            || self.doc_path.as_ref() != Some(&draft.base_path)
            || self.document_generation != draft.base_generation
        {
            self.bookmark_draft = None;
            self.message = Some(i18n::t("bookmarks.staleDraft"));
            cx.notify();
            return;
        }
        let Some(path) = draft.selected_path.clone() else {
            self.message = Some(i18n::t("bookmarks.selectFirst"));
            cx.notify();
            return;
        };
        let mut tree = draft.tree.clone();
        let title = self.bookmark_title.read(cx).text().to_string();
        if let Err(error) = crate::bookmarks::rename(&mut tree, &path, &title)
            .and_then(|()| crate::bookmarks::validate_tree(&tree, self.page_sizes.len()))
        {
            self.message = Some(error);
            cx.notify();
            return;
        }
        let (base_doc, base_path, base_generation) = (
            draft.base_doc,
            draft.base_path.clone(),
            draft.base_generation,
        );
        self.bookmark_ticket = self.bookmark_ticket.wrapping_add(1);
        self.bookmark_draft = None;
        self.viewer_focus_pending = true;
        self.begin_edit(
            EditOperation::SetBookmarks {
                tree,
                base_doc,
                base_path,
                base_generation,
            },
            cx,
        );
    }

    fn poll_operation(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.operation_rx.as_ref() else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.operation_rx = None;
                self.operation_pending = false;
                self.abort_close_after_save();
                self.edit_blocked = true;
                self.dirty = true;
                if self.session_id.is_some() {
                    // The worker may have been disconnected after the core committed its request.
                    // Require a state reload before allowing another edit.
                    self.message = Some(i18n::t("editor.reloadRequired"));
                } else {
                    self.message = Some(i18n::t("editor.operationDisconnected"));
                }
                return true;
            }
        };
        self.operation_rx = None;
        self.operation_pending = false;
        match result {
            OperationResult::BookmarksLoaded {
                generation,
                doc,
                path,
                ticket,
                session_id,
                tree,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if ticket == self.bookmark_ticket
                    && self.doc == Some(doc)
                    && self.doc_path.as_ref() == Some(&path)
                {
                    if let Err(error) =
                        crate::bookmarks::validate_tree(&tree, self.page_sizes.len())
                    {
                        self.message = Some(error);
                        return true;
                    }
                    let mut draft = crate::bookmarks::Draft {
                        tree,
                        selected_path: None,
                        base_doc: doc,
                        base_generation: generation,
                        base_path: path,
                    };
                    if let Some(first) = draft.rows().first().cloned() {
                        draft.selected_path = Some(first.path);
                        self.bookmark_title
                            .update(cx, |input, cx| input.set_text(&first.title, cx));
                    } else {
                        self.bookmark_title
                            .update(cx, |input, cx| input.set_text("", cx));
                    }
                    self.bookmark_draft = Some(draft);
                    self.bookmark_focus_pending = true;
                }
            }
            OperationResult::ObjectHit {
                generation,
                session_id,
                selection,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                self.object_sel = selection;
            }
            OperationResult::TextLines {
                generation,
                session_id,
                page_index,
                data,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if let Some((key, page)) = self.text_reading.take()
                    && page == page_index
                {
                    self.text_edit.set_page(
                        &key,
                        page,
                        crate::text_edit_model::read_lines(&data),
                        None,
                        Some(crate::paragraph_dialog::read_paragraphs(&data)),
                    );
                    // Bản sửa mới (định dạng, hoàn tác): chọn lại đoạn ở cùng chỗ, hàng định dạng giữ đoạn.
                    if let Some(re) = self.text_reselect.clone()
                        && crate::format_bar::apply_reselect(&mut self.text_edit, &re, page)
                    {
                        self.text_reselect = None;
                    }
                }
            }
            OperationResult::NotesLoaded {
                generation,
                doc,
                path,
                ticket,
                session_id,
                notes,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if ticket == self.notes_ticket
                    && self.doc == Some(doc)
                    && self.doc_path.as_ref() == Some(&path)
                {
                    self.notes = notes;
                    self.notes_open = true;
                }
            }
            OperationResult::LinksLoaded {
                generation,
                doc,
                path,
                ticket,
                session_id,
                links,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if ticket == self.links_ticket
                    && self.doc == Some(doc)
                    && self.doc_path.as_ref() == Some(&path)
                {
                    self.links = links;
                    self.links_loaded = true;
                    self.links_open = true;
                    self.hovered_link = None;
                }
            }
            OperationResult::LayersLoaded {
                generation,
                doc,
                path,
                ticket,
                session_id,
                layers,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if ticket == self.layers_ticket
                    && self.doc == Some(doc)
                    && self.doc_path.as_ref() == Some(&path)
                {
                    self.layers = layers;
                    self.layers_loaded = true;
                    self.layers_open = true;
                    let selected_item = self
                        .layer_selected
                        .as_deref()
                        .and_then(|id| self.layers.iter().find(|l| l.id == id))
                        .or_else(|| self.layers.first())
                        .cloned();
                    self.layer_selected = selected_item.as_ref().map(|l| l.id.clone());
                    let name_text = selected_item.as_ref().map_or("", |l| l.name.as_str());
                    self.layer_name_input
                        .update(cx, |input, cx| input.set_text(name_text, cx));
                }
            }
            OperationResult::FormsLoaded {
                generation,
                doc,
                path,
                ticket,
                session_id,
                data,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if ticket == self.forms_ticket
                    && self.doc == Some(doc)
                    && self.doc_path.as_ref() == Some(&path)
                {
                    if self.forms_flatten_confirm
                        && (data.fields.is_empty() || self.document_signed)
                    {
                        self.forms_flatten_confirm = false;
                        self.message = Some(i18n::t(if self.document_signed {
                            "errors.BLOCKED_BY_SIGNATURE"
                        } else {
                            "forms.empty"
                        }));
                    }
                    let draft = crate::forms_fill::FormDraft::new(data);
                    self.forms_draft = Some(draft);
                    self.rebuild_forms_controls(cx);
                    self.forms_open = true;
                    self.forms_focus_pending = true;
                }
            }
            OperationResult::TypeFilterLoaded {
                generation,
                session_id,
                data,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                self.type_filter_data = Some(data);
            }
            OperationResult::Applied {
                generation,
                session_id,
                path,
                doc,
                sizes,
                changed_pages,
                post_selection,
                notes,
                links,
                layers,
                forms,
                can_undo,
                can_redo,
                dirty,
                note,
            } => {
                if generation != self.document_generation {
                    self.close_render_doc(doc);
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                // Sửa chữ: bản sửa mới có mã đoạn mới. Đọc lại dòng; khung vừa ghi đóng; vùng chọn được chọn
                // lại ở cùng chỗ khi trang đọc xong (hàng định dạng giữ đoạn, R7.05).
                if let Some(re) = crate::format_bar::remember_selection(&self.text_edit) {
                    self.text_reselect = Some(re);
                }
                self.text_revision = self.text_revision.wrapping_add(1);
                // Khung vừa ghi biến mất cùng tiêu điểm của nó: trả tiêu điểm về trang để Ctrl+S, Ctrl+Z, Ctrl+H
                // dùng được ngay (trước đây phải bấm chuột lại).
                if self.text_edit.session.is_some() {
                    self.viewer_focus_pending = true;
                }
                self.text_edit.close_session();
                if std::mem::take(&mut self.text_draft_committing) {
                    self.text_edit.close_draft();
                    self.viewer_focus_pending = true;
                }
                self.text_edit.set_selection(None);
                self.text_reading = None;
                if let Some(notes) = notes {
                    self.notes = notes;
                }
                if let Some(links) = links {
                    self.links = links;
                    self.links_loaded = true;
                    self.hovered_link = None;
                }
                if let Some(layers) = layers {
                    self.layers = layers;
                    self.layers_loaded = true;
                    let selected_item = self
                        .layer_selected
                        .as_deref()
                        .and_then(|id| self.layers.iter().find(|l| l.id == id))
                        .or_else(|| self.layers.first())
                        .cloned();
                    self.layer_selected = selected_item.as_ref().map(|l| l.id.clone());
                    let name_text = selected_item.as_ref().map_or("", |l| l.name.as_str());
                    self.layer_name_input
                        .update(cx, |input, cx| input.set_text(name_text, cx));
                }
                self.type_filter_kinds.clear();
                self.type_filter_data = None;
                let anchor = self.spread.as_ref().and_then(|spread| {
                    reload::capture_spread(spread, self.scroll_y, self.content_height())
                });
                {
                    let old_page_count = self.page_sizes.len();
                    let changed = reload::changed_pages(changed_pages.as_ref(), sizes.len());
                    let cached_before: std::collections::BTreeMap<usize, usize> =
                        self.cache_image_ids().into_iter().collect();
                    let mut removed_images = std::collections::BTreeMap::new();
                    for &page in &changed {
                        if let Some(image) = self.cache_remove(page) {
                            removed_images.insert(page, image.id.0);
                            self.to_drop.push(image);
                        }
                        self.texts.remove(&page);
                    }
                    for page in sizes.len()..old_page_count {
                        if let Some(image) = self.cache_remove(page) {
                            removed_images.insert(page, image.id.0);
                            self.to_drop.push(image);
                        }
                        self.texts.remove(&page);
                        if let Some(image) = self.thumbnail_cache.remove(&page) {
                            self.to_drop.push(image);
                        }
                    }
                    self.stale
                        .retain(|page| *page < sizes.len() && !changed.contains(page));
                    crate::debug::set_cache_invalidation(serde_json::json!({
                        "before": cached_before,
                        "changedPages": changed,
                        "removed": removed_images,
                    }));
                    self.thumbnail_pending
                        .retain(|page, _| *page < sizes.len() && !changed.contains(page));
                    for page in &changed {
                        if let Some(image) = self.thumbnail_cache.remove(page) {
                            self.to_drop.push(image);
                        }
                    }
                    self.bookmarks = self
                        .call(|id, reply| Job::Bookmarks { id, doc, reply })
                        .unwrap_or_default();
                    // Revision mới có thể vừa được ký (hoặc hoàn tác về trước khi ký): cập nhật cờ
                    // đã ký để chặn sửa trang và chứng nhận lần hai. Không đọc được thì coi là đã ký.
                    self.document_signed = self
                        .call(|id, reply| Job::HasSignatures { id, doc, reply })
                        .unwrap_or(true);
                    self.page_sizes = sizes.clone();
                    self.page_selection = match post_selection {
                        PostSelection::Keep => self.page_selection.clamp(sizes.len()),
                        PostSelection::AfterDelete(deleted) => {
                            page_ops::selection_after_delete(&deleted, sizes.len())
                        }
                        PostSelection::AfterDuplicate(duplicated) => {
                            page_ops::selection_after_duplicate(&duplicated, sizes.len())
                        }
                        PostSelection::AfterInsert { at, count } => {
                            page_ops::selection_after_insert(at, count, sizes.len())
                        }
                        PostSelection::AfterReplace(replaced) => {
                            page_ops::selection_after_replace(&replaced, sizes.len())
                        }
                        PostSelection::AfterReorder(selected) => {
                            PageSelection::from_pages(selected)
                        }
                    };
                    let display_sizes = oriented_sizes(&sizes, self.view_rotation);
                    self.sidebar_layout = Some(SidebarLayout::new(
                        &display_sizes,
                        THUMBNAIL_WIDTH,
                        THUMBNAIL_GAP,
                    ));
                    self.page_grid = Some(GridLayout::new(
                        &display_sizes,
                        2,
                        GRID_CELL_WIDTH,
                        GRID_GAP,
                    ));
                    self.organizer_layout_size = None;
                    if self.selection.is_some_and(|selection| {
                        selection.anchor.0 >= sizes.len() || selection.focus.0 >= sizes.len()
                    }) {
                        self.selection = None;
                    }
                    self.pending.clear();
                    self.text_pending.clear();
                    self.form_widgets.clear();
                    self.form_widgets_pending.clear();
                    self.hovered_form_widget = None;
                    self.focused_form_widget = None;
                    let form_info = self
                        .call(|id, reply| Job::FormInfo { id, doc, reply })
                        .unwrap_or_default();
                    self.form_info = Some(form_info);
                    let old = self.doc.replace(doc);
                    if let Some(old) = old {
                        self.close_render_doc(old);
                    }
                    let (spread, scroll) = reload::restore_spread(
                        display_sizes.clone(),
                        self.page_mode,
                        PAGE_GAP,
                        PAGE_GAP,
                        anchor,
                        self.content_height(),
                    );
                    self.layout = Some(Layout::new(display_sizes, PAGE_GAP, spread.zoom()));
                    self.spread = Some(spread);
                    self.scroll_y = scroll;
                    // A revision must keep the user's explicit zoom. If either fit mode remained
                    // active, the next frame could silently choose a different zoom using the new
                    // page dimensions.
                    self.fit_width = false;
                    self.fit_page = false;
                    self.doc_path = Some(path);
                    self.edit_blocked = false;
                    let query = self.find.query().to_string();
                    if !query.is_empty() {
                        self.find.set_query(&query);
                    }
                    self.message = note.clone();
                    self.insert_image = None;
                    self.insert_image_drag = None;
                    self.image_adjust_open = false;
                    if let Some(forms_data) = forms {
                        self.forms_close_on_apply = false;
                        self.forms_flatten_confirm = false;
                        self.forms_create_pending = None;
                        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
                        self.forms_draft = Some(crate::forms_fill::FormDraft::new(forms_data));
                        self.rebuild_forms_controls(cx);
                        self.forms_open = true;
                        self.forms_focus_pending = true;
                    } else if self.forms_close_on_apply {
                        self.forms_close_on_apply = false;
                        self.forms_open = false;
                        self.forms_draft = None;
                        self.forms_controls.clear();
                        self.forms_focus_field = None;
                        self.forms_focus_pending = false;
                        self.viewer_focus_pending = true;
                    } else if !self.forms_open {
                        self.forms_draft = None;
                        self.forms_controls.clear();
                    }
                    self.object_sel = None;
                    self.object_drag = None;
                    if let Some((page_index, point)) = self.object_rehit.take() {
                        let skip_text = self.text_edit.active;
                        self.begin_edit(
                            EditOperation::HitObject {
                                page_index,
                                point,
                                skip_text,
                            },
                            cx,
                        );
                    }
                }
            }
            OperationResult::Extracted {
                generation,
                session_id,
                output_path,
                warnings,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                self.message = Some(if warnings.is_empty() {
                    i18n::t("pages.extracted")
                } else {
                    format!("{}: {}", i18n::t("pages.extracted"), warnings.join("; "))
                });
                self.pending_open_tabs.push(output_path);
            }
            OperationResult::Saved {
                generation,
                session_id,
                path,
                warnings,
                can_undo,
                can_redo,
                dirty,
            } => {
                if generation != self.document_generation {
                    if let Some(supervisor) = self.supervisor.clone() {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                self.session_id = Some(session_id);
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.dirty = dirty;
                if let Some(path) = path {
                    self.source_path = Some(path.clone());
                    self.source_fingerprint = source_guard::fingerprint(&path).ok();
                }
                if self.close_after_save {
                    if !self.dirty {
                        self.close_after_save = false;
                        self.ready_to_close = true;
                    } else {
                        self.abort_close_after_save();
                    }
                }
                self.message = Some(
                    if warnings.iter().any(|warning| {
                        warning.contains("original owner password could not be preserved")
                    }) {
                        i18n::t("editor.savedOwnerPasswordWarning")
                    } else if warnings
                        .iter()
                        .any(|warning| warning.contains("unknown owner password"))
                    {
                        i18n::t("editor.savedRestrictionsWarning")
                    } else if warnings.is_empty() {
                        i18n::t("editor.saved")
                    } else {
                        i18n::t("editor.savedWithWarning")
                    },
                );
            }
            OperationResult::SourceChanged {
                generation,
                verdict,
            } => {
                self.abort_close_after_save();
                if generation != self.document_generation {
                    return true;
                }
                self.source_warning = Some(verdict);
            }
            OperationResult::Failed {
                generation,
                session_id,
                message,
                refresh_required,
            } => {
                self.forms_close_on_apply = false;
                self.abort_close_after_save();
                if generation != self.document_generation {
                    if let (Some(supervisor), Some(session_id)) =
                        (self.supervisor.clone(), session_id)
                    {
                        close_session_async(supervisor, session_id);
                    }
                    return true;
                }
                if let Some(id) = session_id {
                    self.session_id = Some(id);
                }
                if refresh_required {
                    self.edit_blocked = true;
                    self.dirty = true;
                    self.message = Some(i18n::t("editor.reloadRequired"));
                    return true;
                }
                self.insert_image_drag = None;
                self.object_drag = None;
                if let Some((key, page)) = self.text_reading.take() {
                    // Không đọc lại trang này ở bản sửa này (tránh vòng lặp khi lõi lỗi mãi).
                    self.text_edit.set_page(&key, page, Vec::new(), None, None);
                }
                if let Some(session) = self.text_edit.session.as_mut() {
                    // Ghi hỏng: giữ khung và chữ đang gõ (D64), cho ghi lại.
                    session.committing = false;
                }
                // Khung chữ mới cũng vậy: còn mở với chữ của nó.
                self.text_draft_committing = false;
                // Không lưu thiếu đoạn vừa ghi hỏng (D116).
                self.save_queued = None;
                self.message = Some(message);
            }
        }
        true
    }

    /// Mở `path` (nếu có). Trả về viewer; lỗi mở hiện ở `message` thay vì làm sập app.
    pub fn open(
        handle: RenderHandle,
        path: Option<PathBuf>,
        supervisor: Option<Arc<Mutex<Supervisor>>>,
        settings: Entity<SettingsPanel>,
        shared_cache: SharedCache,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache_owner = shared_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .allocate_owner();
        let search = cx.new(|cx| TextInput::new(cx, "Tìm trong tài liệu"));
        let zoom_input = cx.new(|cx| TextInput::new(cx, i18n::t("zoom.percentPlaceholder")));
        let zoom_subscription = cx.subscribe(
            &zoom_input,
            |this: &mut Viewer, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    let value = input.read(cx).text().to_string();
                    this.apply_zoom_percent(&value, cx);
                }
            },
        );
        let subscription = cx.subscribe(
            &search,
            |this: &mut Viewer, _, event: &TextInputEvent, cx| this.on_search_event(*event, cx),
        );
        // Cài đặt đổi (giao diện, ngôn ngữ) thì vẽ lại.
        let settings_subscription = cx.observe(&settings, |_, _, cx| cx.notify());
        let password_input = cx.new(|cx| TextInput::new(cx, i18n::t("password.label")));
        password_input.update(cx, |input, cx| input.set_secure(true, cx));
        let password_subscription = cx.subscribe(
            &password_input,
            |this: &mut Viewer, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submit) {
                    this.submit_password(cx);
                }
            },
        );
        let focus = cx.focus_handle();
        let focus_for_password = focus.clone();
        let source_warning_review = cx.focus_handle();
        let source_warning_reopen = cx.focus_handle();
        let undo_focus = cx.focus_handle();
        let redo_focus = cx.focus_handle();
        let save_focus = cx.focus_handle();
        let bookmark_title = cx.new(|cx| TextInput::new(cx, i18n::t("bookmarks.titlePlaceholder")));
        let text_session_input = cx.new(|cx| {
            let mut area = chef_ui::text_area::TextArea::new(cx);
            area.set_blink(true);
            area
        });
        let text_session_subscription = cx.subscribe(
            &text_session_input,
            |this: &mut Viewer, _, event: &TextInputEvent, cx| {
                this.on_text_session_event(*event, cx);
            },
        );
        let text_draft_input = cx.new(|cx| {
            let mut area = chef_ui::text_area::TextArea::new(cx);
            area.set_blink(true);
            area
        });
        let text_draft_subscription = cx.subscribe(
            &text_draft_input,
            |this: &mut Viewer, _, event: &TextInputEvent, cx| {
                this.on_text_draft_event(*event, cx);
            },
        );
        let format_inputs = [0, 1, 2, 3].map(|_| cx.new(|cx| TextInput::new(cx, "")));
        let format_subscriptions: Vec<Subscription> = format_inputs
            .iter()
            .enumerate()
            .map(|(slot, input)| {
                cx.subscribe(
                    input,
                    move |this: &mut Viewer, _, event: &TextInputEvent, cx| {
                        this.on_format_input(slot, *event, cx);
                    },
                )
            })
            .collect();
        let props_inputs = [0, 1, 2].map(|_| cx.new(|cx| TextInput::new(cx, "")));
        let props_subscriptions: Vec<Subscription> = props_inputs
            .iter()
            .enumerate()
            .map(|(slot, input)| {
                cx.subscribe(
                    input,
                    move |this: &mut Viewer, _, event: &TextInputEvent, cx| {
                        this.on_props_input(slot, *event, cx);
                    },
                )
            })
            .collect();
        let bookmark_subscription = cx.subscribe(
            &bookmark_title,
            |this: &mut Viewer, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => cx.notify(),
                TextInputEvent::Submit => this.apply_bookmark_rename(cx),
                TextInputEvent::SubmitBack
                | TextInputEvent::Commit
                | TextInputEvent::Save
                | TextInputEvent::Cancel => {}
            },
        );
        let bookmark_close_focus = cx.focus_handle();
        let bookmark_apply_focus = cx.focus_handle();
        let note_content = cx.new(|cx| TextInput::new(cx, i18n::t("notes.contentPlaceholder")));
        let note_author = cx.new(|cx| TextInput::new(cx, i18n::t("notes.authorPlaceholder")));
        let note_subscription = cx.subscribe(&note_content, |_, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed) {
                cx.notify();
            }
        });
        let note_author_subscription =
            cx.subscribe(&note_author, |_, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    cx.notify();
                }
            });
        let note_close_focus = cx.focus_handle();
        let note_apply_focus = cx.focus_handle();
        let link_target_input = cx.new(|cx| TextInput::new(cx, i18n::t("links.form.uri")));
        let link_subscription =
            cx.subscribe(&link_target_input, |_, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    cx.notify();
                }
            });
        let link_close_focus = cx.focus_handle();
        let link_apply_focus = cx.focus_handle();
        let image_crop_input = cx.new(|cx| TextInput::new(cx, i18n::t("objects.image.crop")));
        let image_crop_subscription =
            cx.subscribe(&image_crop_input, |_, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    cx.notify();
                }
            });
        let image_adjust_close_focus = cx.focus_handle();
        let image_adjust_apply_focus = cx.focus_handle();
        let layer_name_input = cx.new(|cx| TextInput::new(cx, i18n::t("layers.renamePlaceholder")));
        let layer_name_subscription =
            cx.subscribe(&layer_name_input, |_, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    cx.notify();
                }
            });
        let layers_close_focus = cx.focus_handle();
        let forms_close_focus = cx.focus_handle();
        let forms_apply_focus = cx.focus_handle();
        let forms_cancel_focus = cx.focus_handle();
        let forms_add_focus = cx.focus_handle();
        let forms_create_required_focus = cx.focus_handle();
        let forms_create_cancel_focus = cx.focus_handle();
        let forms_create_submit_focus = cx.focus_handle();
        let forms_flatten_focus = cx.focus_handle();
        let forms_flatten_cancel_focus = cx.focus_handle();
        let forms_flatten_confirm_focus = cx.focus_handle();
        let forms_create_name_input = cx.new(|cx| TextInput::new(cx, i18n::t("forms.name")));
        let forms_create_name_sub = cx.subscribe(
            &forms_create_name_input,
            |this: &mut Viewer, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.forms_create_draft.name = input.read(cx).text().to_string();
                    this.message = None;
                    cx.notify();
                }
            },
        );
        let forms_create_label_input = cx.new(|cx| TextInput::new(cx, i18n::t("forms.tooltip")));
        let forms_create_label_sub = cx.subscribe(
            &forms_create_label_input,
            |this: &mut Viewer, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.forms_create_draft.label = input.read(cx).text().to_string();
                    this.message = None;
                    cx.notify();
                }
            },
        );
        let forms_create_options_input = cx.new(|cx| TextInput::new(cx, i18n::t("forms.options")));
        let forms_create_options_sub = cx.subscribe(
            &forms_create_options_input,
            |this: &mut Viewer, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.forms_create_draft.options_text = input.read(cx).text().to_string();
                    this.message = None;
                    cx.notify();
                }
            },
        );
        let forms_create_maxlen_input = cx.new(|cx| TextInput::new(cx, i18n::t("forms.maxLength")));
        let forms_create_maxlen_sub = cx.subscribe(
            &forms_create_maxlen_input,
            |this: &mut Viewer, input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.forms_create_draft.max_len_text = input.read(cx).text().to_string();
                    this.message = None;
                    cx.notify();
                }
            },
        );
        let mut viewer = Viewer {
            handle,
            supervisor,
            search,
            zoom_input,
            _subscriptions: vec![
                subscription,
                zoom_subscription,
                settings_subscription,
                password_subscription,
                bookmark_subscription,
                text_session_subscription,
                text_draft_subscription,
                note_subscription,
                note_author_subscription,
                link_subscription,
                image_crop_subscription,
                layer_name_subscription,
                forms_create_name_sub,
                forms_create_label_sub,
                forms_create_options_sub,
                forms_create_maxlen_sub,
            ]
            .into_iter()
            .chain(format_subscriptions)
            .chain(props_subscriptions)
            .collect(),
            appearance_observer_installed: false,
            settings,
            find: Find::default(),
            focus,
            texts: HashMap::new(),
            text_pending: HashMap::new(),
            form_info: None,
            form_widgets: HashMap::new(),
            form_widgets_pending: HashMap::new(),
            hovered_form_widget: None,
            focused_form_widget: None,
            forms_open: false,
            forms_ticket: 0,
            forms_close_on_apply: false,
            forms_draft: None,
            forms_controls: HashMap::new(),
            forms_focus_field: None,
            forms_focus_pending: false,
            forms_close_focus,
            forms_apply_focus,
            forms_cancel_focus,
            forms_drawing: false,
            forms_draw_drag: None,
            forms_create_pending: None,
            forms_create_draft: crate::forms_create::CreateFormDraft::default(),
            forms_create_name_input,
            forms_create_label_input,
            forms_create_options_input,
            forms_create_maxlen_input,
            forms_add_focus,
            forms_create_required_focus,
            forms_create_cancel_focus,
            forms_create_submit_focus,
            forms_flatten_confirm: false,
            forms_flatten_focus,
            forms_flatten_cancel_focus,
            forms_flatten_confirm_focus,
            selection: None,
            dragging: false,
            draw_tool: None,
            insert_image: None,
            insert_image_drag: None,
            object_mode: false,
            text_edit: crate::text_edit_state::TextEditState::default(),
            text_reading: None,
            text_revision: 0,
            text_session_input,
            text_draft_input,
            text_draft_committing: false,
            text_draft_focus_now: false,
            text_draft_focus_pending: false,
            text_session_focus_pending: false,
            text_dragging: false,
            text_reselect: None,
            text_fonts_reading: false,
            text_preview: None,
            text_preview_seq: None,
            format_inputs,
            props_inputs,
            save_queued: None,
            saves_deferred: 0,
            save_box_commit_tried: false,
            object_sel: None,
            object_rehit: None,
            object_drag: None,
            draw_gesture: None,
            draw_color: "#E53935".to_string(),
            draw_width: 2.0,
            draw_menu_open: false,
            content_bounds: Rc::new(Cell::new(None)),
            doc_path: None,
            source_path: None,
            source_fingerprint: None,
            source_password: None,
            export_model: None,
            sign_box: None,
            session_id: None,
            operation_rx: None,
            switch_rx: None,
            operation_pending: false,
            document_generation: 0,
            can_undo: false,
            can_redo: false,
            dirty: false,
            edit_blocked: false,
            tab_closing: false,
            close_after_save: false,
            save_for_close_aborted: false,
            ready_to_close: false,
            retry_reload_focus: cx.focus_handle(),
            source_warning: None,
            source_warning_review,
            source_warning_reopen,
            undo_focus,
            redo_focus,
            save_focus,
            bookmark_title,
            bookmark_close_focus,
            bookmark_apply_focus,
            bookmark_draft: None,
            bookmark_ticket: 0,
            bookmark_focus_pending: false,
            bookmark_drag_target: None,
            note_content,
            note_author,
            note_close_focus,
            note_apply_focus,
            notes: Vec::new(),
            notes_open: false,
            notes_ticket: 0,
            note_filter: crate::notes_list::NoteFilter::default(),
            note_form_mode: None,
            links: Vec::new(),
            links_open: false,
            links_loaded: false,
            links_ticket: 0,
            link_form_mode: None,
            link_kind: crate::links::LinkTargetKind::Uri,
            link_target_input,
            link_close_focus,
            link_apply_focus,
            hovered_link: None,
            image_adjust_open: false,
            image_adjust_state: crate::image_edit::AdjustState::default(),
            image_crop_input,
            image_adjust_close_focus,
            image_adjust_apply_focus,
            image_fit: crate::image_edit::ImageFit::Contain,
            layers: Vec::new(),
            layers_open: false,
            layers_loaded: false,
            layers_ticket: 0,
            layer_selected: None,
            layer_name_input,
            layers_close_focus,
            type_filter_kinds: Vec::new(),
            type_filter_data: None,
            props_open: false,
            props_view: None,
            props_close: cx.focus_handle(),
            password_open: false,
            password_path: None,
            password_wrong: false,
            password_input: password_input.clone(),
            password_handles: password::Handles {
                input: password_input.read(cx).focus_handle(cx),
                close: cx.focus_handle(),
                open: cx.focus_handle(),
                return_to: focus_for_password.clone(),
            },
            password_focus_pending: false,
            viewer_focus_pending: false,
            doc: None,
            layout: None,
            spread: None,
            page_sizes: Vec::new(),
            view_rotation: 0,
            page_mode: PageMode::Continuous,
            slideshow_restore_fullscreen: None,
            sidebar_layout: None,
            page_grid: None,
            organizer_layout_size: None,
            goto_after_layout: None,
            fit_width: true,
            fit_page: false,
            scroll_y: 0.0,
            viewport: (0.0, 0.0),
            shared_cache,
            cache_owner,
            pending: HashMap::new(),
            raster_key: 0,
            stale: std::collections::HashSet::new(),
            bookmarks: Vec::new(),
            sidebar_outline: false,
            sidebar_grid: false,
            sidebar_scroll_y: 0.0,
            sidebar_visible: Vec::new(),
            page_selection: PageSelection::empty(),
            drag_target: None,
            document_signed: false,
            page_context_at: None,
            toolbar_more_at: None,
            toolbar_more_focus: (0..17).map(|_| cx.focus_handle()).collect(),
            page_context_root: Rc::new(Cell::new(None)),
            page_context_focus: (0..23).map(|_| cx.focus_handle()).collect(),
            pending_open_tabs: Vec::new(),
            pending_op_values: None,
            process_host: None,
            thumbnail_cache: HashMap::new(),
            thumbnail_pending: HashMap::new(),
            to_drop: Vec::new(),
            message: None,
            night: false,
            kind: None,
        };
        match path {
            Some(p) => viewer.open_path(p, cx),
            None => viewer.message = Some("Cách dùng: chef-app <tệp.pdf>".into()),
        }
        viewer.start_poll(cx);
        viewer
    }

    /// Mở một phiên đã được `recovery.restore` khôi phục (TASKS_RUST R3.13).
    pub fn open_restored(
        handle: RenderHandle,
        restored: &serde_json::Value,
        supervisor: Option<Arc<Mutex<Supervisor>>>,
        settings: Entity<SettingsPanel>,
        shared_cache: SharedCache,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut viewer = Self::open(handle, None, supervisor, settings, shared_cache, cx);
        viewer.apply_restored_session(restored);
        viewer
    }

    fn apply_restored_session(&mut self, restored: &serde_json::Value) {
        let state = restored.get("state").unwrap_or(restored);
        let Some(session_id) = state
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            self.message = Some(i18n::t("editor.operationFailed"));
            return;
        };
        let Some(revision_path) = state
            .get("revisionPath")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
        else {
            self.message = Some(i18n::t("editor.revisionMissing"));
            return;
        };
        let source_path = state
            .get("sourcePath")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let (doc, sizes) = match load_revision(&self.handle, revision_path.clone()) {
            Ok(loaded) => loaded,
            Err(e) => {
                self.message = Some(e);
                return;
            }
        };
        let document_signed = self
            .call(|id, reply| Job::HasSignatures { id, doc, reply })
            .unwrap_or(true);
        let form_info = self
            .call(|id, reply| Job::FormInfo { id, doc, reply })
            .unwrap_or_default();
        let bookmarks = self
            .call(|id, reply| Job::Bookmarks { id, doc, reply })
            .unwrap_or_default();
        self.kind = self.sample_kind(doc, sizes.len());
        self.clear_document_state();
        if let Some(previous) = self.doc.replace(doc) {
            self.close_render_doc(previous);
        }
        self.form_info = Some(form_info);
        self.document_signed = document_signed;
        self.doc_path = Some(revision_path);
        self.source_fingerprint = source_path
            .as_deref()
            .and_then(|p| source_guard::fingerprint(p).ok());
        self.source_path = source_path;
        self.source_password = None;
        if let Some(sup) = self.supervisor.as_ref().and_then(|sup| sup.lock().ok()) {
            sup.session_opened(&session_id);
        }
        self.session_id = Some(session_id);
        self.operation_rx = None;
        self.operation_pending = false;
        self.document_generation = self.document_generation.wrapping_add(1);
        let SessionFlags {
            can_undo,
            can_redo,
            dirty,
        } = SessionFlags::read(state);
        self.can_undo = can_undo;
        self.can_redo = can_redo;
        self.dirty = dirty;
        self.source_warning = None;
        self.page_sizes = sizes.clone();
        let display_sizes = oriented_sizes(&sizes, self.view_rotation);
        self.sidebar_layout = Some(SidebarLayout::new(
            &display_sizes,
            THUMBNAIL_WIDTH,
            THUMBNAIL_GAP,
        ));
        self.page_grid = Some(GridLayout::new(
            &display_sizes,
            2,
            GRID_CELL_WIDTH,
            GRID_GAP,
        ));
        self.organizer_layout_size = None;
        self.spread = Some(SpreadLayout::new(
            display_sizes.clone(),
            self.page_mode,
            PAGE_GAP,
            PAGE_GAP,
            1.0,
        ));
        self.layout = Some(Layout::new(display_sizes, PAGE_GAP, 1.0));
        self.fit_width = true;
        self.fit_page = false;
        self.scroll_y = 0.0;
        self.bookmarks = bookmarks;
        self.sidebar_outline = !self.bookmarks.is_empty();
        self.sidebar_grid = false;
        self.sidebar_scroll_y = 0.0;
        self.sidebar_visible.clear();
        self.message = None;
    }

    /// Mở một file. Nếu file cần mật khẩu thì hỏi mật khẩu (R2.26); lỗi khác hiện ở thông báo.
    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.operation_pending {
            self.message = Some(i18n::t("editor.waitCurrentOperation"));
            return;
        }
        if self.switch_rx.is_some() {
            self.message = Some(i18n::t("editor.sessionClosing"));
            return;
        }
        if let Some(session_id) = self.session_id.clone() {
            if self.dirty {
                self.message = Some(i18n::t("editor.saveBeforeSwitch"));
                cx.notify();
                return;
            }
            let Some(supervisor) = self.supervisor.clone() else {
                self.message = Some(i18n::t("editor.coreUnavailable"));
                cx.notify();
                return;
            };
            let (tx, rx) = channel();
            self.switch_rx = Some(rx);
            self.message = Some(i18n::t("editor.sessionClosing"));
            std::thread::spawn(move || {
                let result = supervisor
                    .lock()
                    .map_err(|_| i18n::t("editor.coreUnavailable"))
                    .and_then(|sup| {
                        sup.request(
                            "session.close",
                            &serde_json::json!({"sessionId":session_id}),
                        )
                        .map_err(call_error_text)?;
                        sup.session_closed(&session_id);
                        Ok(path)
                    });
                let _ = tx.send(result);
            });
            cx.notify();
            return;
        }
        match self.load(path.clone(), None) {
            Ok(()) => {}
            Err(e) if e == chef_pdf::render::PASSWORD_REQUIRED => {
                self.password_path = Some(path);
                self.password_wrong = false;
                self.password_open = true;
                self.password_focus_pending = true;
            }
            Err(e) => {
                // Không ghi đường dẫn tài liệu vào nhật ký: chỉ sự kiện.
                crate::logging::error("mở tệp lỗi");
                self.message = Some(e);
            }
        }
    }

    fn poll_session_switch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.switch_rx.as_ref() else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(i18n::t("editor.operationDisconnected"))
            }
        };
        self.switch_rx = None;
        match result {
            Ok(path) => {
                self.session_id = None;
                self.can_undo = false;
                self.can_redo = false;
                self.dirty = false;
                self.open_path(path, cx);
            }
            Err(message) => self.message = Some(message),
        }
        true
    }

    /// Enter trong ô mật khẩu: thử mở bằng mật khẩu đã nhập, rồi xóa mật khẩu khỏi bộ nhớ.
    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.password_path.clone() else {
            return;
        };
        let typed = zeroize::Zeroizing::new(self.password_input.read(cx).text().to_string());
        self.password_input
            .update(cx, |input, cx| input.clear_sensitive(cx));
        let result = self.load(path, Some(typed));
        match result {
            Ok(()) => {
                self.close_password_state();
                // Ô mật khẩu vừa biến mất: không trả tiêu điểm thì phím tắt của viewer không còn tới được.
                self.viewer_focus_pending = true;
            }
            Err(e) if e == chef_pdf::render::PASSWORD_WRONG => {
                self.password_wrong = true;
                self.password_focus_pending = true;
            }
            Err(e) => {
                self.close_password_state();
                self.message = Some(e);
            }
        }
        cx.notify();
    }

    fn close_password_state(&mut self) {
        self.password_open = false;
        self.password_path = None;
        self.password_wrong = false;
        self.password_focus_pending = false;
    }

    /// Đóng hộp nhập mật khẩu mà không mở file: xóa ô nhập và trả tiêu điểm.
    fn close_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_password_state();
        self.password_input
            .update(cx, |input, cx| input.clear_sensitive(cx));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Ctrl+D: đọc thuộc tính của tài liệu đang mở rồi mở hộp thoại Thuộc tính (R2.27).
    /// In tài liệu đang xem (R9.03): hộp thoại in của Windows, rồi render và gửi từng trang ở luồng nền.
    #[cfg(windows)]
    fn print_document(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.operation_pending || self.tab_closing {
            return;
        }
        let Some(doc) = self.doc else {
            return;
        };
        if !crate::print::begin() {
            return;
        }
        let handle = self.handle.clone();
        let sizes = self.page_sizes.clone();
        let current = self.current_page_index();
        let title = self
            .doc_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(
                || "Chef PDF".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
        // Hộp thoại in và việc gửi trang đều chạy ngoài luồng giao diện: hộp thoại có cửa sổ chủ là cửa
        // sổ chính, nên luồng giao diện phải rảnh để xử lý tin nhắn của nó.
        let rx = crate::print::run_in_sta(move || {
            let result = match crate::print::choose(sizes.len(), current) {
                Ok(None) => Ok(None),
                Ok(Some(target)) => {
                    crate::print::spool(target, &handle, doc, &sizes, &title).map(Some)
                }
                Err(e) => Err(e),
            };
            crate::print::end();
            result
        });
        let task = cx.background_executor().spawn(async move {
            rx.recv()
                .unwrap_or_else(|_| Err("luồng in dừng đột ngột".to_string()))
        });
        cx.spawn(async move |this, cx| {
            let result: Result<Option<usize>, String> = task.await;
            let _ = this.update(cx, |this, cx| {
                this.message = match result {
                    Ok(Some(n)) => Some(i18n::t_with("print.done", &[("count", &n.to_string())])),
                    Ok(None) => None,
                    Err(e) => Some(i18n::t_with("print.error", &[("error", &e)])),
                };
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(not(windows))]
    fn print_document(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.message = Some(i18n::t("print.unsupported"));
        cx.notify();
    }

    fn open_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc else {
            return;
        };
        let props = match self.call(|id, reply| Job::Properties { id, doc, reply }) {
            Ok(props) => props,
            Err(e) => {
                self.message = Some(e);
                return;
            }
        };
        let (name, size) = match self.doc_path.as_ref() {
            Some(path) => (
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            ),
            None => (String::new(), 0),
        };
        let page_no = self
            .layout
            .as_ref()
            .map(|l| *l.visible(self.scroll_y, self.viewport.1).start() + 1)
            .unwrap_or(1);
        let page_pt = props.first_page_pt;
        self.props_view = Some(properties::View {
            file_name: name,
            location: self.doc_path.as_ref().map(|p| p.display().to_string()),
            file_size: size,
            version: props.version,
            page_count: props.page_count,
            page_pt,
            page_no,
            metadata: props.metadata,
        });
        self.props_open = true;
        window.focus(&self.props_close, cx);
        cx.notify();
    }

    /// Đóng hộp thoại Thuộc tính và trả tiêu điểm về khung viewer.
    fn close_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.props_open = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Gửi một job và chờ trả lời. Dùng cho thao tác mở và đọc kích thước (nhanh).
    fn call<R>(&self, make: impl FnOnce(u64, Sender<Reply<R>>) -> Job) -> Result<R, String> {
        let (tx, rx) = channel();
        let id = self.handle.next_id();
        self.handle.send(make(id, tx))?;
        let reply = rx
            .recv()
            .map_err(|_| "luồng render không trả lời".to_string())?;
        if reply.id != id {
            return Err(format!("id trả lời {} không khớp {id}", reply.id));
        }
        reply.result
    }

    fn load(
        &mut self,
        path: PathBuf,
        password: Option<zeroize::Zeroizing<String>>,
    ) -> Result<(), String> {
        let fingerprint = source_guard::fingerprint(&path)
            .map_err(|e| format!("Không thể ghi nhận file gốc: {e}"))?;
        let protected_password = password.as_ref().cloned();
        let doc = self.call(|id, reply| Job::Open {
            id,
            path: path.clone(),
            password,
            reply,
        })?;
        // If pdfium cannot inspect signature fields, keep the document read-only.
        let document_signed = self
            .call(|id, reply| Job::HasSignatures { id, doc, reply })
            .unwrap_or(true);
        let form_info = self
            .call(|id, reply| Job::FormInfo { id, doc, reply })
            .unwrap_or_default();
        let count = self.call(|id, reply| Job::PageCount { id, doc, reply })?;
        let mut sizes = Vec::with_capacity(count);
        for index in 0..count {
            sizes.push(self.call(|id, reply| Job::PageSize {
                id,
                doc,
                index,
                reply,
            })?);
        }
        let bookmarks = self.call(|id, reply| Job::Bookmarks { id, doc, reply })?;
        self.kind = self.sample_kind(doc, count);
        self.clear_document_state();
        if let Some(previous) = self.doc {
            self.close_render_doc(previous);
        }
        self.doc = Some(doc);
        self.form_info = Some(form_info);
        self.document_signed = document_signed;
        self.doc_path = Some(path.clone());
        self.source_path = Some(path);
        self.source_fingerprint = Some(fingerprint);
        self.source_password = protected_password;
        self.session_id = None;
        self.operation_rx = None;
        self.operation_pending = false;
        self.document_generation = self.document_generation.wrapping_add(1);
        self.can_undo = false;
        self.can_redo = false;
        self.dirty = false;
        self.source_warning = None;
        self.page_sizes = sizes.clone();
        let display_sizes = oriented_sizes(&sizes, self.view_rotation);
        self.sidebar_layout = Some(SidebarLayout::new(
            &display_sizes,
            THUMBNAIL_WIDTH,
            THUMBNAIL_GAP,
        ));
        self.page_grid = Some(GridLayout::new(
            &display_sizes,
            2,
            GRID_CELL_WIDTH,
            GRID_GAP,
        ));
        self.organizer_layout_size = None;
        self.spread = Some(SpreadLayout::new(
            display_sizes.clone(),
            self.page_mode,
            PAGE_GAP,
            PAGE_GAP,
            1.0,
        ));
        self.layout = Some(Layout::new(display_sizes, PAGE_GAP, 1.0));
        self.bookmarks = bookmarks;
        self.sidebar_scroll_y = 0.0;
        self.sidebar_visible.clear();
        Ok(())
    }

    /// Drop per-document UI state. The GPU images are released on the next render pass.
    fn clear_document_state(&mut self) {
        self.save_queued = None;
        self.cache_clear_owner();
        self.pending.clear();
        self.thumbnail_pending.clear();
        for (_, image) in self.thumbnail_cache.drain() {
            self.to_drop.push(image);
        }
        self.text_pending.clear();
        self.texts.clear();
        self.form_widgets_pending.clear();
        self.form_widgets.clear();
        self.hovered_form_widget = None;
        self.focused_form_widget = None;
        self.form_info = None;
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_draft = None;
        self.forms_controls.clear();
        self.forms_focus_field = None;
        self.forms_focus_pending = false;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.forms_create_pending = None;
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_flatten_confirm = false;
        self.find.clear();
        self.selection = None;
        self.dragging = false;
        // Sửa chữ: bản sửa mới có mã đoạn mới. Khung vừa ghi xong thì đóng; vùng chọn và trang đang đọc bỏ.
        self.text_edit.close_session();
        self.text_edit.set_selection(None);
        self.text_reading = None;
        self.text_dragging = false;
        self.text_reselect = None;
        if std::mem::take(&mut self.text_draft_committing) {
            self.text_edit.close_draft();
        }
        self.scroll_y = 0.0;
        self.fit_width = true;
        self.fit_page = false;
        self.bookmarks.clear();
        self.sidebar_layout = None;
        self.page_grid = None;
        self.sidebar_scroll_y = 0.0;
        self.sidebar_visible.clear();
        self.page_selection = PageSelection::empty();
        self.page_context_at = None;
        self.document_signed = false;
        self.insert_image = None;
        self.insert_image_drag = None;
        self.image_adjust_open = false;
        self.object_sel = None;
        self.object_rehit = None;
        self.object_drag = None;
        self.links.clear();
        self.links_open = false;
        self.links_loaded = false;
        self.link_form_mode = None;
        self.hovered_link = None;
        self.layers.clear();
        self.layers_open = false;
        self.layers_loaded = false;
        self.layer_selected = None;
        self.type_filter_kinds.clear();
        self.type_filter_data = None;
    }

    /// Queue a close behind all currently queued pdfium work, so document handles do not leak.
    fn close_render_doc(&self, doc: DocId) {
        let (tx, _rx) = channel();
        let id = self.handle.next_id();
        let _ = self.handle.send(Job::Close { id, doc, reply: tx });
    }

    /// Kiểm tra định kỳ các yêu cầu đang chờ và nạp ảnh về cache.
    fn start_poll(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MS))
                    .await;
                if this
                    .update(cx, |viewer, cx| {
                        // Chỉ vẽ lại khi có gì mới (tránh vẽ lại liên tục mỗi 16 ms).
                        let images = viewer.poll();
                        let thumbnails = viewer.poll_thumbnails();
                        let found = viewer.poll_find();
                        let texts = viewer.poll_text();
                        let form_widgets = viewer.poll_form_widgets();
                        let operation = viewer.poll_operation(cx);
                        let operation = viewer.run_queued_save(cx) || operation;
                        let switched = viewer.poll_session_switch(cx);
                        let scanning = viewer.scanning();
                        if images
                            || thumbnails
                            || found
                            || texts
                            || form_widgets
                            || scanning
                            || operation
                            || switched
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Nạp các ảnh đã render xong. Trả true nếu có ảnh mới.
    fn poll(&mut self) -> bool {
        let ready: Vec<(usize, Reply<PageImage>)> = self
            .pending
            .iter()
            .filter_map(|(index, rx)| rx.try_recv().ok().map(|reply| (*index, reply)))
            .collect();
        let any = !ready.is_empty();
        for (index, reply) in ready {
            self.pending.remove(&index);
            match reply.result {
                Ok(mut page) => {
                    if self.night {
                        crate::night::invert_bgra(&mut page.bgra);
                    }
                    match to_render_image(page, self.view_rotation) {
                        Ok((image, bytes)) => {
                            self.stale.remove(&index);
                            self.cache_insert(index, image, bytes);
                        }
                        Err(e) => self.message = Some(e),
                    }
                }
                Err(e) => self.message = Some(e),
            }
        }
        any
    }

    /// Nạp thumbnail raster hoàn tất. Kết quả của trang đã cuộn khỏi vùng nhìn bị bỏ ngay.
    fn poll_thumbnails(&mut self) -> bool {
        let ready: Vec<(usize, Reply<PageImage>)> = self
            .thumbnail_pending
            .iter()
            .filter_map(|(index, rx)| rx.try_recv().ok().map(|reply| (*index, reply)))
            .collect();
        let any = !ready.is_empty();
        for (index, reply) in ready {
            self.thumbnail_pending.remove(&index);
            if !self.sidebar_visible.contains(&index) {
                continue;
            }
            match reply.result {
                Ok(mut page) => {
                    if self.night {
                        crate::night::invert_bgra(&mut page.bgra);
                    }
                    match to_render_image(page, self.view_rotation) {
                        Ok((image, _bytes)) => {
                            if let Some(previous) = self.thumbnail_cache.insert(index, image) {
                                self.to_drop.push(previous);
                            }
                        }
                        Err(error) => self.message = Some(error),
                    }
                }
                Err(error) => self.message = Some(error),
            }
        }
        any
    }

    /// Gửi thêm yêu cầu đọc chữ cho việc tìm và nhận các trang đã đọc xong. Trả true nếu có khớp mới.
    fn poll_find(&mut self) -> bool {
        let (Some(doc), Some(count)) = (self.doc, self.layout.as_ref().map(|l| l.page_count()))
        else {
            return false;
        };
        self.find.feed(&self.handle, doc, count);
        self.find.poll()
    }

    /// Đọc chữ cho các trang trong vùng giữ, bỏ chữ của trang đã ra khỏi vùng. Trả true nếu có chữ mới.
    fn poll_text(&mut self) -> bool {
        let (Some(layout), Some(doc)) = (self.layout.as_ref(), self.doc) else {
            return false;
        };
        let keep = self
            .spread
            .as_ref()
            .map(|s| s.buffered_pages(self.scroll_y, self.content_height(), BUFFER_PAGES))
            .unwrap_or_else(|| {
                layout
                    .full_scale_set(self.scroll_y, self.content_height(), BUFFER_PAGES)
                    .collect()
            });
        let selected_pages = self
            .selection
            .map(|selection| [selection.anchor.0, selection.focus.0]);
        let ready: Vec<(usize, Reply<PageText>)> = self
            .text_pending
            .iter()
            .filter_map(|(index, rx)| rx.try_recv().ok().map(|reply| (*index, reply)))
            .collect();
        let any = !ready.is_empty();
        for (index, reply) in ready {
            self.text_pending.remove(&index);
            if let Ok(text) = reply.result {
                self.texts.insert(index, Arc::new(text));
            }
        }
        if let Some(selection) = self.selection {
            for endpoint in [selection.anchor, selection.focus] {
                if self
                    .texts
                    .get(&endpoint.0)
                    .is_some_and(|text| endpoint.1 >= text.chars.len())
                {
                    self.selection = None;
                    break;
                }
            }
        }
        self.texts.retain(|i, _| {
            keep.contains(i) || selected_pages.is_some_and(|pages| pages.contains(i))
        });
        let mut wanted: Vec<usize> = keep
            .iter()
            .copied()
            .filter(|i| !self.texts.contains_key(i) && !self.text_pending.contains_key(i))
            .collect();
        if let Some(pages) = selected_pages {
            for page in pages {
                if !keep.contains(&page)
                    && !self.texts.contains_key(&page)
                    && !self.text_pending.contains_key(&page)
                {
                    wanted.push(page);
                }
            }
        }
        for index in wanted {
            let (tx, rx) = channel();
            let id = self.handle.next_id();
            if self
                .handle
                .send(Job::PageText {
                    id,
                    doc,
                    index,
                    reply: tx,
                })
                .is_ok()
            {
                self.text_pending.insert(index, rx);
            }
        }
        any
    }

    /// Reads visible/buffered page form widgets via PDFium form-fill FFI (R4.21).
    fn poll_form_widgets(&mut self) -> bool {
        let Some(form_info) = self.form_info else {
            return false;
        };
        if !form_info.form_env_active {
            return false;
        }
        let (Some(layout), Some(doc)) = (self.layout.as_ref(), self.doc) else {
            return false;
        };
        let keep = self
            .spread
            .as_ref()
            .map(|s| s.buffered_pages(self.scroll_y, self.content_height(), BUFFER_PAGES))
            .unwrap_or_else(|| {
                layout
                    .full_scale_set(self.scroll_y, self.content_height(), BUFFER_PAGES)
                    .collect()
            });
        let ready: Vec<(usize, Reply<PageWidgets>)> = self
            .form_widgets_pending
            .iter()
            .filter_map(|(index, rx)| rx.try_recv().ok().map(|reply| (*index, reply)))
            .collect();
        let any = !ready.is_empty();
        for (index, reply) in ready {
            self.form_widgets_pending.remove(&index);
            if let Ok(page_widgets) = reply.result {
                self.form_widgets.insert(index, page_widgets.widgets);
            }
        }
        self.form_widgets.retain(|i, _| *i < self.page_sizes.len());
        let mut wanted: Vec<usize> = keep
            .iter()
            .copied()
            .filter(|i| {
                !self.form_widgets.contains_key(i) && !self.form_widgets_pending.contains_key(i)
            })
            .collect();
        let queued = self.form_widgets_pending.len().saturating_add(wanted.len());
        if self.page_sizes.len() <= 64 && queued < 4 {
            wanted.extend(
                (0..self.page_sizes.len())
                    .filter(|i| {
                        !keep.contains(i)
                            && !self.form_widgets.contains_key(i)
                            && !self.form_widgets_pending.contains_key(i)
                    })
                    .take(4 - queued),
            );
        }
        for index in wanted {
            let (tx, rx) = channel();
            let id = self.handle.next_id();
            if self
                .handle
                .send(Job::PageFormWidgets {
                    id,
                    doc,
                    index,
                    reply: tx,
                })
                .is_ok()
            {
                self.form_widgets_pending.insert(index, rx);
            }
        }
        any
    }

    fn forms_view_debug(
        &self,
        widgets: Vec<serde_json::Value>,
        focused_field: Option<&str>,
        page0_rect: Option<[f32; 4]>,
    ) -> serde_json::Value {
        let info = self.form_info.unwrap_or_default();
        let tab_order: Vec<serde_json::Value> =
            crate::forms_fill::order_editable_widgets(&self.form_widgets)
                .into_iter()
                .map(|w| {
                    serde_json::json!({
                        "id": w.id,
                        "name": w.name,
                        "pageIndex": w.page_index,
                        "kind": w.kind.as_str(),
                    })
                })
                .collect();
        let dialog_fields: Vec<serde_json::Value> = self
            .forms_draft
            .as_ref()
            .filter(|_| self.forms_open)
            .map(|draft| {
                draft
                    .doc
                    .fields
                    .iter()
                    .map(|f| {
                        let control_id = draft
                            .control_ids
                            .get(&f.name)
                            .map(String::as_str)
                            .unwrap_or("");
                        let value = draft
                            .values
                            .get(&f.name)
                            .map(crate::forms_fill::FieldValue::to_wire)
                            .unwrap_or(serde_json::Value::Null);
                        serde_json::json!({
                            "name": f.name,
                            "kind": f.kind.as_str(),
                            "page": f.page,
                            "editable": f.can_edit(),
                            "controlId": control_id,
                            "value": value,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let create_open = self.forms_open && self.forms_create_pending.is_some();
        let create_issue = if create_open {
            let existing = self.existing_form_field_names();
            crate::forms_create::validate_create(
                &self.forms_create_draft,
                self.forms_create_pending.as_ref(),
                &existing,
            )
            .map(|issue| issue.as_str())
        } else {
            None
        };
        serde_json::json!({
            "formType": info.form_type.as_str(),
            "formEnvActive": info.form_env_active,
            "jsEnabled": info.js_enabled,
            "xfaLoaded": info.xfa_loaded,
            "pendingPages": self.form_widgets_pending.len(),
            "widgets": widgets,
            "focusedWidget": self.focused_form_widget,
            "tabOrder": tab_order,
            "dialogOpen": self.forms_open,
            "changedCount": self.forms_draft.as_ref().map_or(0, |d| d.changed_count()),
            "dialogFields": dialog_fields,
            "focusedField": focused_field,
            "drawing": self.forms_drawing,
            "createOpen": create_open,
            "createKind": create_open.then_some(self.forms_create_draft.kind.as_str()),
            "createIssue": create_issue,
            "createPendingRect": self.forms_create_pending.map(|p| {
                serde_json::json!({
                    "pageIndex": p.page_index,
                    "rect": p.rect,
                })
            }),
            "page0Rect": page0_rect,
            "flattenConfirmOpen": self.forms_open && self.forms_flatten_confirm,
        })
    }

    /// Chữ của một trang: lấy từ cache, không có thì đọc ngay (dùng khi copy nhiều trang).
    fn text_of(&mut self, page: usize) -> Option<Arc<PageText>> {
        if let Some(text) = self.texts.get(&page) {
            return Some(text.clone());
        }
        let doc = self.doc?;
        let text = Arc::new(
            self.call(|id, reply| Job::PageText {
                id,
                doc,
                index: page,
                reply,
            })
            .ok()?,
        );
        self.texts.insert(page, text.clone());
        Some(text)
    }

    /// Trang và chỉ số ký tự dưới điểm bấm (tọa độ cửa sổ). None nếu điểm không nằm trên chữ đã đọc.
    fn point_to_char(&self, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let layout = self.layout.as_ref()?;
        let (vw, _) = self.viewport;
        let (left, top, _, _) =
            self.content_bounds
                .get()
                .unwrap_or((SIDEBAR_WIDTH, TOOLBAR_H, 0.0, 0.0));
        let (x, y) = (pos.x.as_f32() - left, pos.y.as_f32() - top);
        let zoom = layout.zoom();
        let pages = self
            .spread
            .as_ref()
            .map(|s| s.visible_pages(self.scroll_y, self.content_height()))
            .unwrap_or_else(|| {
                layout
                    .visible(self.scroll_y, self.content_height())
                    .collect()
            });
        for i in pages {
            let (w, h) = layout.page_px(i);
            let (x0, y0) = self
                .spread
                .as_ref()
                .and_then(|s| s.page_rect(i, (vw - SIDEBAR_WIDTH).max(1.0)))
                .map(|r| (r.x, r.y - self.scroll_y))
                .unwrap_or_else(|| {
                    (
                        ((vw - w) / 2.0).max(0.0),
                        layout.page_top(i) - self.scroll_y,
                    )
                });
            if y < y0 || y > y0 + h {
                continue;
            }
            let text = self.texts.get(&i)?;
            let (page_w, page_h) = self.page_sizes.get(i).copied().unwrap_or((w, h));
            let (display_x, display_y) = ((x - x0) / zoom, (y - y0) / zoom);
            let (pdf_x, pdf_y) =
                display_to_pdf(display_x, display_y, page_w, page_h, self.view_rotation);
            let idx = char_at(&text.chars, pdf_x, pdf_y)?;
            return Some((i, idx));
        }
        None
    }

    /// Convert a pointer on any visible page to the displayed-page coordinate space used by annots.
    /// This does not read the text layer, so scanned pages can be drawn on too.
    fn point_to_page(&self, pos: Point<Pixels>) -> Option<(usize, [f32; 2])> {
        let layout = self.layout.as_ref()?;
        let (vw, _) = self.viewport;
        let (left, top, _, _) =
            self.content_bounds
                .get()
                .unwrap_or((SIDEBAR_WIDTH, TOOLBAR_H, 0.0, 0.0));
        let (x, y) = (pos.x.as_f32() - left, pos.y.as_f32() - top);
        let zoom = layout.zoom();
        let pages = self
            .spread
            .as_ref()
            .map(|spread| spread.visible_pages(self.scroll_y, self.content_height()))
            .unwrap_or_else(|| {
                layout
                    .visible(self.scroll_y, self.content_height())
                    .collect()
            });
        for page in pages {
            let (page_view_width, page_view_height) = layout.page_px(page);
            let (page_left, page_top) = self
                .spread
                .as_ref()
                .and_then(|spread| spread.page_rect(page, (vw - SIDEBAR_WIDTH).max(1.0)))
                .map(|rect| (rect.x, rect.y - self.scroll_y))
                .unwrap_or_else(|| {
                    (
                        ((vw - page_view_width) / 2.0).max(0.0),
                        layout.page_top(page) - self.scroll_y,
                    )
                });
            let view_x = (x - page_left) / zoom;
            let view_y = (y - page_top) / zoom;
            if view_x < 0.0
                || view_y < 0.0
                || view_x > page_view_width / zoom
                || view_y > page_view_height / zoom
            {
                continue;
            }
            let (page_width, page_height) = self.page_sizes.get(page).copied()?;
            let (display_x, display_y) =
                display_to_pdf(view_x, view_y, page_width, page_height, self.view_rotation);
            return Some((page, [display_x, display_y]));
        }
        None
    }

    #[allow(dead_code)]
    fn cycle_draw_tool(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        self.draw_tool = match self.draw_tool {
            None => Some(crate::draw::Tool::Rectangle),
            Some(crate::draw::Tool::Rectangle) => Some(crate::draw::Tool::Line),
            Some(crate::draw::Tool::Line) => Some(crate::draw::Tool::Arrow),
            Some(crate::draw::Tool::Arrow) => Some(crate::draw::Tool::Ellipse),
            Some(crate::draw::Tool::Ellipse) => Some(crate::draw::Tool::Pen),
            Some(crate::draw::Tool::Pen) => Some(crate::draw::Tool::Erase),
            Some(crate::draw::Tool::Erase) => None,
        };
        self.draw_gesture = None;
        self.insert_image = None;
        self.insert_image_drag = None;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.selection = None;
        cx.notify();
    }

    fn choose_image_file(&self, cx: &Context<Self>) -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("CHEF_E2E_IMAGE_PATH") {
            return Some(PathBuf::from(path));
        }
        let initial_dir = self
            .source_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(PathBuf::from)
            .or_else(|| self.settings.read(cx).save_dir().map(PathBuf::from));
        crate::dialogs::open_image(initial_dir.as_deref())
    }

    fn toggle_insert_image(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        if self.insert_image.is_some() {
            self.insert_image = None;
            self.insert_image_drag = None;
            cx.notify();
            return;
        }
        let Some(path) = self.choose_image_file(cx) else {
            return;
        };
        match crate::insert_image::load_placement(path) {
            Ok(placement) => {
                self.insert_image = Some(placement);
                self.insert_image_drag = None;
                self.object_mode = false;
                crate::edit_mode::leave(&mut self.text_edit);
                self.object_sel = None;
                self.object_rehit = None;
                self.object_drag = None;
                self.draw_tool = None;
                self.draw_gesture = None;
                self.forms_drawing = false;
                self.forms_draw_drag = None;
                self.selection = None;
            }
            Err(error) => {
                self.message = Some(error);
            }
        }
        cx.notify();
    }

    fn replace_selected_image(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        let Some(sel) = self.object_sel.clone().filter(|s| s.kind == "image") else {
            return;
        };
        let Some(path) = self.choose_image_file(cx) else {
            return;
        };
        match crate::image_edit::replace_image_params(
            sel.page_index,
            &sel.id,
            &path,
            self.image_fit,
        ) {
            Ok(params) => {
                self.object_rehit = Some((sel.page_index, sel.center()));
                self.begin_edit(
                    EditOperation::DrawShape {
                        op_id: "content.replaceImage",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn open_image_adjust(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        if self.object_sel.as_ref().is_none_or(|s| s.kind != "image") {
            return;
        }
        self.image_adjust_state = crate::image_edit::AdjustState::default();
        self.image_crop_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.message = None;
        self.image_adjust_open = true;
        cx.notify();
    }

    fn close_image_adjust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.image_adjust_open = false;
        self.message = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn apply_image_adjust(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        let Some(sel) = self.object_sel.clone().filter(|s| s.kind == "image") else {
            return;
        };
        let crop_raw = self.image_crop_input.read(cx).text().to_owned();
        let crop = match crate::image_edit::parse_crop(&crop_raw) {
            Ok(crop) => crop,
            Err(error) => {
                self.message = Some(error);
                cx.notify();
                return;
            }
        };
        let mut adj = self.image_adjust_state.clone();
        adj.crop = crop;
        match crate::image_edit::adjust_image_params(sel.page_index, &sel.id, &adj) {
            Ok(params) => {
                self.image_adjust_open = false;
                self.object_rehit = Some((sel.page_index, sel.center()));
                self.begin_edit(
                    EditOperation::DrawShape {
                        op_id: "content.adjustImage",
                        params,
                    },
                    cx,
                );
            }
            Err(error) => {
                self.message = Some(error);
                cx.notify();
            }
        }
    }

    fn toggle_object_mode(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        self.object_mode = !self.object_mode;
        self.image_adjust_open = false;
        self.object_sel = None;
        self.object_rehit = None;
        self.object_drag = None;
        if self.object_mode {
            crate::edit_mode::leave(&mut self.text_edit);
            self.draw_tool = None;
            self.draw_gesture = None;
            self.insert_image = None;
            self.insert_image_drag = None;
            self.forms_drawing = false;
            self.forms_draw_drag = None;
            self.selection = None;
        }
        cx.notify();
    }

    fn edit_busy(&self) -> crate::edit_mode::Busy {
        crate::edit_mode::Busy {
            operation_pending: self.operation_pending,
            switching: self.switch_rx.is_some(),
            edit_blocked: self.edit_blocked,
            signed: self.document_signed,
        }
    }

    /// Chế độ Sửa chữ vừa bật: tắt các công cụ khác (một công cụ trên trang mỗi lúc) và bỏ thông báo khóa.
    fn clear_tools_for_text_edit(&mut self) {
        self.object_mode = false;
        self.object_sel = None;
        self.object_rehit = None;
        self.object_drag = None;
        self.image_adjust_open = false;
        self.draw_tool = None;
        self.draw_gesture = None;
        self.draw_menu_open = false;
        self.insert_image = None;
        self.insert_image_drag = None;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        let locked = i18n::t(crate::edit_mode::LOCKED_KEY);
        if self.message.as_deref() == Some(locked.as_str()) {
            self.message = None;
        }
    }

    /// Kết quả bật chế độ: dọn công cụ khác, hoặc báo tài liệu đã ký. Trả `false` khi không đổi gì.
    fn apply_text_edit_toggle(&mut self, outcome: crate::edit_mode::Toggle) -> bool {
        use crate::edit_mode::Toggle;
        match outcome {
            Toggle::On | Toggle::Unchanged => self.clear_tools_for_text_edit(),
            Toggle::Off => {}
            Toggle::Signed => self.message = Some(i18n::t(crate::edit_mode::SIGNED_KEY)),
            Toggle::Refused => return false,
        }
        true
    }

    /// Nút "Sửa chữ" và lệnh `edit.textEdit` (R7.01).
    fn toggle_text_edit(&mut self, cx: &mut Context<Self>) {
        if self.doc.is_none() {
            return;
        }
        if self.text_edit.active && self.text_edit.session.is_some() {
            // D64: tắt chế độ thì ghi đoạn đang sửa.
            self.commit_text_session(cx);
        }
        if self.text_edit.active && crate::text_add::has_text(&self.text_edit) {
            // D64: và khung chữ mới đang gõ (khung còn tới khi ghi xong).
            self.commit_text_draft(cx);
        }
        let busy = self.edit_busy();
        let outcome = crate::edit_mode::toggle(&mut self.text_edit, busy);
        if self.apply_text_edit_toggle(outcome) {
            cx.notify();
        }
    }

    /// Lệnh `edit.addText`: mở chế độ Sửa chữ với công cụ Thêm văn bản (D66).
    fn add_text_mode(&mut self, cx: &mut Context<Self>) {
        if self.doc.is_none() {
            return;
        }
        let busy = self.edit_busy();
        let outcome = crate::edit_mode::enter_add_text(&mut self.text_edit, busy);
        if self.apply_text_edit_toggle(outcome) {
            cx.notify();
        }
    }

    /// Enter khi có chữ đang chọn: lối vào "Sửa" (D65). Chế độ Xem thì khóa và báo (B11); chế độ Sửa chữ thì
    /// mở khung sửa trên vùng bôi đen (R7.02). Trả `true` nếu đã xử lý.
    fn request_text_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.doc.is_none() {
            return false;
        }
        match crate::edit_mode::require_active(&self.text_edit) {
            Err(key) => {
                if self.selection.is_none() {
                    return false;
                }
                self.message = Some(i18n::t(key));
                cx.notify();
                true
            }
            Ok(()) => self.open_text_session(cx),
        }
    }

    /// Đọc dòng của trang nhìn thấy cho chế độ Sửa chữ: một trang mỗi lần, chỉ khi chế độ bật và viewer rảnh.
    fn read_text_lines_if_needed(&mut self, visible: &[usize], cx: &mut Context<Self>) {
        let key = crate::text_replace::lines_key(self.document_generation, self.text_revision);
        self.text_edit.reset_for(&key);
        if self
            .text_reading
            .as_ref()
            .is_some_and(|(reading, _)| *reading != key)
        {
            self.text_reading = None;
        }
        // Panel đang mở sẽ từ chối lệnh đọc: chờ panel đóng rồi đọc, không đánh dấu trang rỗng.
        let busy = self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.doc.is_none()
            || self.bookmark_draft.is_some()
            || self.notes_open
            || self.links_open
            || self.layers_open
            || self.forms_open;
        let Some(page) = crate::text_replace::next_page_to_read(
            &self.text_edit,
            visible,
            self.text_reading.is_some(),
            busy,
        ) else {
            self.read_fonts_if_needed(cx);
            return;
        };
        self.text_reading = Some((key.clone(), page));
        self.begin_edit(EditOperation::ReadTextLines { page_index: page }, cx);
        if !self.operation_pending {
            // Bị từ chối (một bảng khác đang mở): không thử lại trang này ở bản sửa này.
            self.text_reading = None;
            self.text_edit.set_page(&key, page, Vec::new(), None, None);
        }
    }

    /// Danh sách font cho ô chọn font (R7.05): `text.listFonts` một lần khi chế độ bật, ở luồng nền, không qua
    /// hàng đợi sửa của viewer (quét font của máy có thể mất vài giây; viewer vẫn nhận chuột trong lúc đó).
    /// Danh sách không thuộc tài liệu nên giữ qua các tài liệu.
    fn read_fonts_if_needed(&mut self, cx: &mut Context<Self>) {
        if !self.text_edit.active || self.text_edit.fonts.is_some() || self.text_fonts_reading {
            return;
        }
        // Lõi cần một phiên cho lệnh này (không đọc hay đổi tài liệu): dùng phiên của tài liệu khi đã có.
        let (Some(supervisor), Some(session_id)) =
            (self.supervisor.clone(), self.session_id.clone())
        else {
            return;
        };
        self.text_fonts_reading = true;
        let job = cx.background_executor().spawn(async move {
            let (id, waiter) = {
                let Ok(sup) = supervisor.lock() else {
                    return Vec::new();
                };
                match chef_rpc::ops::start(
                    &sup,
                    "text.listFonts",
                    Some(&session_id),
                    &serde_json::json!({}),
                ) {
                    Ok(id) => (id, sup.waiter()),
                    Err(_) => return Vec::new(),
                }
            };
            match chef_rpc::ops::wait_job_with_waiter(&waiter, &id, Duration::from_secs(120)) {
                chef_rpc::ops::JobEnd::Finished(v) => {
                    crate::format_bar::parse_fonts(v.get("data").unwrap_or(&v))
                }
                _ => Vec::new(),
            }
        });
        cx.spawn(async move |this, cx| {
            let fonts = job.await;
            let _ = this.update(cx, |viewer, cx| {
                viewer.text_fonts_reading = false;
                viewer.text_edit.fonts = Some(fonts);
                cx.notify();
            });
        })
        .detach();
    }

    /// Bấm lên tay nắm của đối tượng đang chọn: bắt đầu kéo hay đổi cỡ. Trả `true` nếu đã bắt đầu.
    fn start_object_handle_drag(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        if let Some(sel) = self.object_sel.clone()
            && let Some(zoom) = self.layout.as_ref().map(Layout::zoom)
            && let Some(point) = self.point_on_page(sel.page_index, ev.position)
            && let Some(handle) = chef_viewer::handles::hit_test_handle(sel.bbox, point, zoom)
        {
            self.object_drag = Some(ObjectDrag {
                generation: self.document_generation,
                sel,
                handle,
                start: point,
                cur: point,
                shift: ev.modifiers.shift,
                moved: false,
            });
            cx.notify();
            return true;
        }
        false
    }

    /// Chuột trong chế độ Sửa chữ (D66, D69): bấm ra ngoài khung đang mở thì ghi (D64); bấm lên tay nắm
    /// của đối tượng đang chọn thì kéo; bấm lên dòng chữ thì chọn chữ (nhấp đúp chọn từ, Shift kéo dài) và
    /// bỏ chọn đối tượng; bấm chỗ không có chữ thì chọn hình hay ảnh ở đó, bỏ qua đối tượng chữ.
    fn text_edit_mouse_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.selection = None;
        self.dragging = false;
        if self.text_edit.session.is_some() {
            self.commit_text_session(cx);
            return;
        }
        // Thêm văn bản (R7.07): bấm ra ngoài khung có chữ thì ghi nó; không thì mở khung tại điểm.
        if self.text_edit.draft.is_some() || self.text_edit.adding_text {
            use crate::text_add::DraftPress;
            let press = match self.point_to_page(ev.position) {
                Some((page, [x, y])) => Some(crate::text_add::press(
                    &self.text_edit,
                    page,
                    f64::from(x),
                    f64::from(y),
                )),
                // Bấm ngoài trang: ghi khung có chữ, bỏ khung trống.
                None if crate::text_add::has_text(&self.text_edit) => Some(DraftPress::CommitOpen),
                None => None,
            };
            match press {
                Some(DraftPress::CommitOpen) => self.commit_text_draft(cx),
                Some(DraftPress::Open { page_index, x, y }) if self.text_edit.adding_text => {
                    self.text_edit.set_selection(None);
                    self.object_sel = None;
                    self.text_edit
                        .open_draft(crate::text_replace::DOC_ID, page_index, x, y);
                    self.text_draft_input
                        .update(cx, |input, cx| input.set_text_selected("", 0, 0, cx));
                    self.text_draft_focus_now = true;
                }
                _ => self.text_edit.close_draft(),
            }
            cx.notify();
            return;
        }
        if self.start_object_handle_drag(ev, cx) {
            return;
        }
        self.object_drag = None;
        let Some((page, [x, y])) = self.point_to_page(ev.position) else {
            self.text_edit.set_selection(None);
            self.object_sel = None;
            cx.notify();
            return;
        };
        match crate::text_line::press_target(&self.text_edit, page, f64::from(x), f64::from(y)) {
            crate::text_line::PressTarget::Text => {
                if !ev.modifiers.shift {
                    self.object_sel = None;
                }
                self.text_edit.select_at(
                    page,
                    f64::from(x),
                    f64::from(y),
                    ev.modifiers.shift,
                    ev.click_count >= 2,
                );
                self.text_dragging = self.text_edit.selection.is_some() && ev.click_count < 2;
            }
            crate::text_line::PressTarget::Objects => {
                self.text_edit.set_selection(None);
                self.begin_object_hit(ev.position, cx);
            }
        }
        cx.notify();
    }

    fn text_edit_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(page) = self.text_edit.selection.as_ref().map(|s| s.page_index) else {
            return;
        };
        if let Some([x, y]) = self.point_on_page(page, ev.position) {
            self.text_edit.drag_selection(f64::from(x), f64::from(y));
            cx.notify();
        }
    }

    /// Mở khung sửa trên vùng đang chọn, vùng đó được chọn sẵn trong ô nhập (D70).
    fn open_text_session(&mut self, cx: &mut Context<Self>) -> bool {
        if self.text_edit.session.is_some() || self.operation_pending {
            return self.text_edit.session.is_some();
        }
        let Some(open) = self
            .text_edit
            .session_for_selection(crate::text_replace::DOC_ID)
        else {
            return false;
        };
        let (anchor, caret) = (open.anchor.unwrap_or(0), open.caret.unwrap_or(0));
        let text = open.original.clone();
        self.text_edit.open_session(open);
        self.text_session_input.update(cx, |input, cx| {
            input.set_text_selected(&text, anchor, caret, cx)
        });
        self.text_session_focus_pending = true;
        self.message = None;
        self.schedule_text_preview(0, cx);
        cx.notify();
        true
    }

    /// Xin `text.previewParagraph` cho chữ đang gõ sau `delay_ms` (R7.06): font gốc hay font thay thế,
    /// ký tự thiếu, chữ tràn. Chạy ở luồng nền với phiên của tài liệu, không qua hàng đợi sửa, nên không
    /// khóa hàng định dạng và không chặn lệnh ghi khung. Câu trả lời của một lần gõ cũ, của bản sửa khác
    /// hay đến khi khung đang ghi bị bỏ.
    fn schedule_text_preview(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        let (Some(supervisor), Some(session_id)) =
            (self.supervisor.clone(), self.session_id.clone())
        else {
            return;
        };
        let Some(session) = self.text_edit.session.as_ref() else {
            self.text_preview = None;
            return;
        };
        let seq = session.seq;
        let revision = self.text_revision;
        let params = crate::font_fallback::preview_params(session);
        let executor = cx.background_executor().clone();
        self.text_preview = Some(cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                executor.timer(Duration::from_millis(delay_ms)).await;
            }
            let job = executor.spawn(async move {
                let (id, waiter) = {
                    let sup = supervisor
                        .lock()
                        .map_err(|_| i18n::t("editor.operationFailed"))?;
                    let id = chef_rpc::ops::start(
                        &sup,
                        "text.previewParagraph",
                        Some(&session_id),
                        &params,
                    )
                    .map_err(call_error_text)?;
                    (id, sup.waiter())
                };
                match chef_rpc::ops::wait_job_with_waiter(&waiter, &id, Duration::from_secs(60)) {
                    chef_rpc::ops::JobEnd::Finished(v) => Ok(v.get("data").cloned().unwrap_or(v)),
                    chef_rpc::ops::JobEnd::Failed(error) => {
                        Err(call_error_text(CallError::Rpc(error)))
                    }
                    _ => Err(i18n::t("editor.operationFailed")),
                }
            });
            let reply = job.await;
            let _ = this.update(cx, |viewer, cx| {
                let current = viewer
                    .text_edit
                    .session
                    .as_ref()
                    .is_some_and(|s| s.seq == seq && !s.committing);
                if !current || viewer.text_revision != revision {
                    return;
                }
                viewer.text_preview_seq = Some(seq);
                match reply {
                    Ok(data) => {
                        let rows = crate::text_edit_model::read_rows(&data);
                        let notes = crate::font_fallback::notes_for(&data);
                        viewer.text_edit.apply_preview(seq, rows, None, notes);
                    }
                    Err(message) => viewer.text_edit.preview_failed(&message),
                }
                cx.notify();
            });
        }));
    }

    /// Ghi khung đang mở: chữ không đổi thì chỉ đóng; có đổi thì `text.editParagraph` (một bản sửa).
    fn commit_text_session(&mut self, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() {
            return;
        }
        let plan = crate::text_edit_state::plan_commit(&mut self.text_edit);
        if let Some(params) = crate::text_replace::commit_params(&plan) {
            self.begin_edit(
                EditOperation::DrawShape {
                    op_id: "text.editParagraph",
                    params,
                },
                cx,
            );
            if !self.operation_pending
                && let Some(session) = self.text_edit.session.as_mut()
            {
                session.committing = false;
            }
        } else {
            self.viewer_focus_pending = true;
        }
        cx.notify();
    }

    /// Ghi khung chữ mới (R7.07): `overlay.addText`, một bản sửa; chữ trống chỉ đóng khung. Lõi từ chối thì
    /// khung còn nguyên chữ (D64).
    fn commit_text_draft(&mut self, cx: &mut Context<Self>) {
        if self.text_draft_committing || self.operation_pending || self.switch_rx.is_some() {
            return;
        }
        match crate::text_add::draft_write(&self.text_edit, self.page_sizes.len()) {
            crate::text_add::DraftWrite::Nothing => {}
            crate::text_add::DraftWrite::JustClose => {
                self.text_edit.close_draft();
                self.viewer_focus_pending = true;
            }
            crate::text_add::DraftWrite::Write(params) => {
                self.text_draft_committing = true;
                self.begin_edit(
                    EditOperation::DrawShape {
                        op_id: "overlay.addText",
                        params,
                    },
                    cx,
                );
                if !self.operation_pending {
                    self.text_draft_committing = false;
                }
            }
        }
        cx.notify();
    }

    fn on_text_draft_event(&mut self, event: TextInputEvent, cx: &mut Context<Self>) {
        use crate::text_replace::SessionKey;
        match crate::text_replace::session_key(event) {
            SessionKey::Changed => {
                if !self.text_draft_committing {
                    let text = self.text_draft_input.read(cx).text().to_string();
                    self.text_edit.patch_draft(&text);
                    cx.notify();
                }
            }
            SessionKey::Commit => self.commit_text_draft(cx),
            SessionKey::Save => self.request_save(crate::paragraph_session::SaveKind::Save, cx),
            SessionKey::Cancel => {
                // Esc: bỏ khung, không ghi gì.
                if !self.text_draft_committing {
                    self.text_edit.close_draft();
                    self.viewer_focus_pending = true;
                    cx.notify();
                }
            }
            SessionKey::Ignore => {}
        }
    }

    /// Esc trong khung: bỏ chữ đang gõ, không ghi gì.
    fn cancel_text_session(&mut self, cx: &mut Context<Self>) {
        if self
            .text_edit
            .session
            .as_ref()
            .is_some_and(|s| s.committing)
        {
            return;
        }
        crate::text_edit_state::discard_pending(&mut self.text_edit);
        self.viewer_focus_pending = true;
        cx.notify();
    }

    fn on_text_session_event(&mut self, event: TextInputEvent, cx: &mut Context<Self>) {
        use crate::text_replace::SessionKey;
        match crate::text_replace::session_key(event) {
            SessionKey::Changed => {
                let input = self.text_session_input.read(cx);
                let text = input.text().to_string();
                let (anchor, caret) = input.selected_chars();
                let changed = self
                    .text_edit
                    .session
                    .as_ref()
                    .is_some_and(|s| s.text != text);
                if changed {
                    self.text_edit.change_session_text(&text, caret, anchor);
                    self.schedule_text_preview(crate::text_edit_state::PREVIEW_DEBOUNCE_MS, cx);
                } else {
                    // Chỉ dời caret: không tăng `seq`, lần xem trước đang chờ vẫn dùng được.
                    self.text_edit.move_session_caret(caret, anchor);
                }
                cx.notify();
            }
            SessionKey::Commit => self.commit_text_session(cx),
            SessionKey::Save => self.request_save(crate::paragraph_session::SaveKind::Save, cx),
            SessionKey::Cancel => self.cancel_text_session(cx),
            SessionKey::Ignore => {}
        }
    }

    /// Một thay đổi của hàng định dạng trên đoạn đang chọn: mỗi thay đổi một bản sửa (R7.05).
    fn apply_format(&mut self, action: crate::format_bar::FormatAction, cx: &mut Context<Self>) {
        let format = crate::format_bar::selected_format(&self.text_edit);
        let busy = self.operation_pending || self.switch_rx.is_some() || self.edit_blocked;
        if crate::format_bar::locked(format.as_ref(), busy, self.document_signed) {
            return;
        }
        let Some(plan) = crate::format_bar::plan(&mut self.text_edit, &action) else {
            cx.notify();
            return;
        };
        let op_id = plan.op_id();
        self.begin_edit(
            EditOperation::DrawShape {
                op_id,
                params: plan.params(),
            },
            cx,
        );
        if !self.operation_pending
            && let Some(session) = self.text_edit.session.as_mut()
        {
            session.committing = false;
        }
        cx.notify();
    }

    /// Một thay đổi từ bảng thuộc tính (R7.11): một lệnh của lõi trên đối tượng đang chọn; đối tượng được
    /// chọn lại sau bản sửa (bấm lại vào tâm của nó, như khi nhích) nên bảng vẫn hiện nó.
    fn props_apply(&mut self, change: PropsChange, cx: &mut Context<Self>) {
        use crate::props_panel::{colour_params, duplicate_change, opacity_change};
        if self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.document_signed
        {
            return;
        }
        let Some(sel) = self.object_sel.clone() else {
            return;
        };
        let Some(object) = sel.props.clone() else {
            return;
        };
        self.viewer_focus_pending = true;
        let (op_id, params, rehit): (&'static str, serde_json::Value, Option<[f32; 2]>) =
            match change {
                PropsChange::Colour(channel, hex) => {
                    let Some(params) = colour_params(&object, channel, &hex) else {
                        return;
                    };
                    ("content.setColor", params, Some(sel.center()))
                }
                PropsChange::Opacity(opacity) => (
                    "content.setOpacity",
                    opacity_change(&object, opacity),
                    Some(sel.center()),
                ),
                PropsChange::Duplicate => {
                    let d = crate::props_panel::DUPLICATE_OFFSET as f32;
                    let c = sel.center();
                    (
                        "content.duplicate",
                        duplicate_change(&object),
                        Some([c[0] + d, c[1] + d]),
                    )
                }
                PropsChange::Order(order) => (
                    "content.reorder",
                    crate::objects::reorder_params(&sel.id, order),
                    Some(sel.center()),
                ),
                PropsChange::Delete => {
                    self.object_delete(cx);
                    return;
                }
            };
        self.object_rehit = rehit.map(|point| (sel.page_index, point));
        self.begin_edit(EditOperation::DrawShape { op_id, params }, cx);
        if !self.operation_pending {
            self.object_rehit = None;
        }
        cx.notify();
    }

    /// Cột thuộc tính đối tượng bên phải (R7.11). Có mặt suốt khi chế độ Chọn đối tượng hay Sửa chữ bật (trang
    /// không co giãn khi chọn); chưa chọn gì thì hiện lời nhắc.
    fn props_column(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        dark: bool,
    ) -> gpui::AnyElement {
        use crate::object_model::PageObject;
        use crate::props_panel::{
            Channel, PANEL_W, actions, current_colour, opacity_percent, rows,
        };
        let palette = theme::palette(dark);
        let entity = cx.entity();
        let busy = self.operation_pending || self.switch_rx.is_some() || self.edit_blocked;
        let off = busy || self.document_signed;
        let object: Option<PageObject> = self.object_sel.as_ref().and_then(|s| s.props.clone());
        let small = chef_theme::shared::TEXT_SM;
        let heading = div()
            .text_size(px(small))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(palette.text))
            .child(i18n::t("objects.panel.title"));
        let mut col = div()
            .id("object-panel")
            .w(px(PANEL_W))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .overflow_y_scroll()
            .bg(rgb(palette.surface))
            .border_l_1()
            .border_color(rgb(palette.border))
            .child(heading);
        a11y::register(Registered {
            id: "object-panel".into(),
            role: "region",
            name: i18n::t("objects.panel.title"),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: None,
            bounds: None,
        });
        let Some(object) = object else {
            crate::debug::set_object_panel(serde_json::json!({ "visible": true, "object": null }));
            return panel_bounds(
                col.child(
                    div()
                        .id("object-panel-none")
                        .text_size(px(small))
                        .text_color(rgb(palette.text_2))
                        .child(i18n::t("objects.panel.none")),
                ),
            );
        };
        let lines = rows(&object, &|k| i18n::t(k));
        let can = actions(&object);
        // Ô không có tiêu điểm hiện giá trị của đối tượng (màu chữ thường, độ mờ phần trăm).
        let shown = [
            current_colour(&object, Channel::Fill).unwrap_or_default(),
            current_colour(&object, Channel::Stroke).unwrap_or_default(),
            format!("{}", opacity_percent(&object)),
        ];
        for (slot, value) in shown.iter().enumerate() {
            let input = &self.props_inputs[slot];
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).text() != value.as_str() {
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        }
        crate::debug::set_object_panel(serde_json::json!({
            "visible": true,
            "object": {
                "id": object.id,
                "kind": format!("{:?}", object.kind).to_lowercase(),
                "pageIndex": object.page_index,
                "fill": current_colour(&object, Channel::Fill),
                "stroke": current_colour(&object, Channel::Stroke),
                "opacity": opacity_percent(&object),
            },
            "rows": lines.iter().map(|(k, v)| serde_json::json!([k, v])).collect::<Vec<_>>(),
            "actions": { "fill": can.fill, "stroke": can.stroke, "image": can.image },
            "locked": off,
        }));
        let act = |change: PropsChange| {
            let entity = entity.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let change = change.clone();
                entity.update(cx, |this, cx| this.props_apply(change, cx));
            }
        };
        let field = |id: &'static str, name: String, input: Entity<TextInput>, width: f32| {
            a11y::register(Registered {
                id: id.to_string(),
                role: "textbox",
                name: name.clone(),
                disabled: off,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(input.read(cx).text().to_string()),
                bounds: None,
            });
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(72.0))
                        .text_size(px(small))
                        .text_color(rgb(palette.text_2))
                        .child(name),
                )
                .child(
                    div()
                        .w(px(width))
                        .h(px(chef_theme::shared::CONTROL_H_SM))
                        .flex()
                        .items_center()
                        .rounded(px(chef_theme::shared::RADIUS_MD))
                        .border_1()
                        .border_color(rgb(palette.border))
                        .bg(rgb(palette.surface))
                        .when(off, |d| d.opacity(0.5))
                        .child(input)
                        .on_children_prepainted(move |bounds, _, _| {
                            if let Some(b) = bounds.first() {
                                a11y::set_bounds(id, *b);
                            }
                        }),
                )
        };
        let swatches =
            |channel: Channel, prefix: &'static str| {
                let current = current_colour(&object, channel);
                div().flex().gap(px(4.0)).children(
                    crate::format_bar::SWATCHES
                        .iter()
                        .enumerate()
                        .map(|(i, colour)| {
                            let id = format!("{prefix}-{i}");
                            let on = current.as_deref() == Some(*colour);
                            a11y::register(Registered {
                                id: id.clone(),
                                role: "button",
                                name: (*colour).to_string(),
                                disabled: off,
                                focused: false,
                                hovered: false,
                                checked: Some(if on { "true" } else { "false" }),
                                value: None,
                                bounds: None,
                            });
                            let rgb_value = u32::from_str_radix(&colour[1..], 16).unwrap_or(0);
                            let on_click = act(PropsChange::Colour(channel, (*colour).to_string()));
                            let key = id.clone();
                            div()
                                .child(
                                    div()
                                        .id(gpui::SharedString::from(id))
                                        .size(px(18.0))
                                        .rounded(px(3.0))
                                        .bg(rgb(rgb_value))
                                        .border_2()
                                        .border_color(rgb(if on {
                                            palette.accent
                                        } else {
                                            palette.border
                                        }))
                                        .when(off, |d| d.opacity(0.4))
                                        .when(!off, |d| {
                                            d.cursor_pointer().on_click(move |ev, window, cx| {
                                                on_click(ev, window, cx)
                                            })
                                        }),
                                )
                                .on_children_prepainted(move |bounds, _, _| {
                                    if let Some(b) = bounds.first() {
                                        a11y::set_bounds(&key, *b);
                                    }
                                })
                        }),
                )
            };
        let button = |id: &'static str, icon: &'static str, label: String| {
            Button::new(id, cx.focus_handle())
                .icon(icon)
                .label(label)
                .size(ButtonSize::Sm)
                .variant(Variant::Ghost)
                .dark(dark)
                .disabled(off)
        };
        for (i, (k, v)) in lines.iter().enumerate() {
            col = col.child(
                div()
                    .id(gpui::SharedString::from(format!("object-prop-{i}")))
                    .flex()
                    .gap(px(8.0))
                    .text_size(px(small))
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_none()
                            .text_color(rgb(palette.text_2))
                            .child(k.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(palette.text))
                            .child(v.clone()),
                    ),
            );
        }
        if can.fill {
            col = col
                .child(field(
                    "object-fill",
                    i18n::t("objects.prop.fill"),
                    self.props_inputs[0].clone(),
                    96.0,
                ))
                .child(swatches(Channel::Fill, "object-fill-swatch"));
        }
        if can.stroke {
            col = col
                .child(field(
                    "object-stroke",
                    i18n::t("objects.prop.stroke"),
                    self.props_inputs[1].clone(),
                    96.0,
                ))
                .child(swatches(Channel::Stroke, "object-stroke-swatch"));
        }
        col = col.child(field(
            "object-opacity",
            i18n::t("objects.prop.opacityValue"),
            self.props_inputs[2].clone(),
            56.0,
        ));
        if can.image {
            let entity = entity.clone();
            col = col.child(
                Button::new("object-image-adjust", cx.focus_handle())
                    .icon("icons/image.svg")
                    .label(i18n::t("objects.image.adjust"))
                    .size(ButtonSize::Sm)
                    .variant(Variant::Ghost)
                    .dark(dark)
                    .disabled(off)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| this.open_image_adjust(cx))
                    }),
            );
        }
        panel_bounds(
            col.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .child(
                        button(
                            "object-delete",
                            "icons/trash-2.svg",
                            i18n::t("objects.act.delete"),
                        )
                        .on_click(act(PropsChange::Delete)),
                    )
                    .child(
                        button(
                            "object-duplicate",
                            "icons/copy.svg",
                            i18n::t("objects.act.duplicate"),
                        )
                        .on_click(act(PropsChange::Duplicate)),
                    ),
            )
            .child(
                div()
                    .text_size(px(small))
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("objects.act.order")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .child(
                        button(
                            "object-front",
                            "icons/arrow-up-to-line.svg",
                            i18n::t("objects.act.front"),
                        )
                        .on_click(act(PropsChange::Order(crate::objects::Order::Front))),
                    )
                    .child(
                        button(
                            "object-back",
                            "icons/arrow-down-to-line.svg",
                            i18n::t("objects.act.back"),
                        )
                        .on_click(act(PropsChange::Order(crate::objects::Order::Back))),
                    )
                    .child(
                        button(
                            "object-forward",
                            "icons/arrow-up.svg",
                            i18n::t("objects.act.forward"),
                        )
                        .on_click(act(PropsChange::Order(crate::objects::Order::Forward))),
                    )
                    .child(
                        button(
                            "object-backward",
                            "icons/arrow-down.svg",
                            i18n::t("objects.act.backward"),
                        )
                        .on_click(act(PropsChange::Order(crate::objects::Order::Backward))),
                    ),
            ),
        )
    }

    /// Enter trong ô màu hay độ mờ của bảng thuộc tính áp giá trị; Esc trả về giá trị đang có.
    fn on_props_input(&mut self, slot: usize, event: TextInputEvent, cx: &mut Context<Self>) {
        use crate::props_panel::Channel;
        match event {
            TextInputEvent::Submit | TextInputEvent::Commit => {
                let text = self.props_inputs[slot].read(cx).text().to_string();
                let change = match slot {
                    0 => crate::format_bar::parse_hex(&text)
                        .map(|hex| PropsChange::Colour(Channel::Fill, hex)),
                    1 => crate::format_bar::parse_hex(&text)
                        .map(|hex| PropsChange::Colour(Channel::Stroke, hex)),
                    _ => crate::props_panel::parse_opacity(&text).map(PropsChange::Opacity),
                };
                match change {
                    Some(change) => self.props_apply(change, cx),
                    None => {
                        self.viewer_focus_pending = true;
                        cx.notify();
                    }
                }
            }
            TextInputEvent::Cancel => {
                self.viewer_focus_pending = true;
                cx.notify();
            }
            _ => {}
        }
    }

    /// Enter trong ô của hàng định dạng áp giá trị; Esc trả về giá trị đang có.
    fn on_format_input(&mut self, slot: usize, event: TextInputEvent, cx: &mut Context<Self>) {
        use crate::format_bar::{FormatAction, parse_hex, parse_number};
        match event {
            TextInputEvent::Submit | TextInputEvent::Commit => {
                let text = self.format_inputs[slot].read(cx).text().to_string();
                let action = match slot {
                    0 => parse_number(&text).map(FormatAction::Size),
                    1 => parse_number(&text).map(FormatAction::Indent),
                    2 => parse_number(&text).map(FormatAction::LineSpacing),
                    _ => parse_hex(&text).map(FormatAction::Color),
                };
                if slot == 2 {
                    // Khoảng dòng không đọc lại được (getLines không có bước dòng): ô trống là giữ nguyên.
                    self.format_inputs[2].update(cx, |input, cx| input.set_text("", cx));
                }
                self.viewer_focus_pending = true;
                match action {
                    Some(action) => self.apply_format(action, cx),
                    None => cx.notify(),
                }
            }
            TextInputEvent::Cancel => {
                if slot == 2 {
                    self.format_inputs[2].update(cx, |input, cx| input.set_text("", cx));
                }
                self.viewer_focus_pending = true;
                cx.notify();
            }
            _ => {}
        }
    }

    /// Hàng định dạng chữ dưới thanh công cụ khi chế độ Sửa chữ bật (R7.05, D14, D66). Không có đoạn đang
    /// chọn thì hàng giữ chỗ với điều khiển tắt, để trang không nhảy.
    fn format_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        dark: bool,
    ) -> gpui::AnyElement {
        use crate::format_bar::{
            ALIGNS, FormatAction, ROW_H, SWATCHES, align_index, font_label, locked, selected_format,
        };
        let palette = theme::palette(dark);
        let entity = cx.entity();
        let format = selected_format(&self.text_edit);
        let busy = self.operation_pending || self.switch_rx.is_some() || self.edit_blocked;
        let off = locked(format.as_ref(), busy, self.document_signed);
        let signed = self.document_signed;
        let number = |n: f64| {
            if n.fract().abs() < 1e-9 {
                format!("{n:.0}")
            } else {
                format!("{n}")
            }
        };
        // Ô không có tiêu điểm hiện giá trị của đoạn đang chọn (ô khoảng dòng luôn trống: giữ nguyên).
        let shown = [
            format
                .as_ref()
                .map(|f| number(f.font_size))
                .unwrap_or_default(),
            format
                .as_ref()
                .map(|f| number(f.indent))
                .unwrap_or_default(),
            String::new(),
            format
                .as_ref()
                .map(|f| f.colour.clone().unwrap_or_else(|| "#000000".into()))
                .unwrap_or_default(),
        ];
        for (slot, value) in shown.iter().enumerate() {
            let input = &self.format_inputs[slot];
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).text() != value.as_str() {
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        }
        let act = |action: FormatAction| {
            let entity = entity.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let action = action.clone();
                entity.update(cx, |this, cx| this.apply_format(action, cx));
            }
        };
        let icon_button = |id: &'static str, icon: &'static str, label: String, on: bool| {
            Button::new(id, cx.focus_handle())
                .icon(icon)
                .aria_label(label)
                .size(ButtonSize::Sm)
                .variant(if on { Variant::Primary } else { Variant::Ghost })
                .dark(dark)
                .disabled(off)
        };
        let field = |id: &'static str, name: String, input: Entity<TextInput>, width: f32| {
            let bounds_key = id.to_string();
            a11y::register(Registered {
                id: id.to_string(),
                role: "textbox",
                name,
                disabled: off,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(input.read(cx).text().to_string()),
                bounds: None,
            });
            div()
                .w(px(width))
                .h(px(chef_theme::shared::CONTROL_H_SM))
                .flex()
                .items_center()
                .rounded(px(chef_theme::shared::RADIUS_MD))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.surface))
                .when(off, |d| d.opacity(0.5))
                .child(input)
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(b) = bounds.first() {
                        a11y::set_bounds(&bounds_key, *b);
                    }
                })
        };
        let fonts = self.text_edit.fonts.clone().unwrap_or_default();
        let machine = i18n::t("textEdit.fmt.machine");
        let mut font_options: Vec<gpui::SharedString> = vec![i18n::t("textEdit.fmt.font").into()];
        font_options.extend(
            fonts
                .iter()
                .map(|f| gpui::SharedString::from(font_label(f, &machine))),
        );
        let font_ids: Vec<String> = fonts.iter().map(|f| f.id.clone()).collect();
        let align_options: Vec<gpui::SharedString> = [
            "textEdit.fmt.alignNone",
            "textEdit.para.alignLeft",
            "textEdit.para.alignCenter",
            "textEdit.para.alignRight",
            "textEdit.para.alignJustify",
        ]
        .iter()
        .map(|k| gpui::SharedString::from(i18n::t(k)))
        .collect();
        let swatches = SWATCHES.iter().enumerate().map(|(i, colour)| {
            let id = format!("fmt-colour-{i}");
            let current = format
                .as_ref()
                .and_then(|f| f.colour.as_deref())
                .unwrap_or("#000000")
                .eq_ignore_ascii_case(colour);
            a11y::register(Registered {
                id: id.clone(),
                role: "button",
                name: format!("{} {colour}", i18n::t("textEdit.para.colour")),
                disabled: off,
                focused: false,
                hovered: false,
                checked: Some(if current { "true" } else { "false" }),
                value: None,
                bounds: None,
            });
            let rgb_value = u32::from_str_radix(&colour[1..], 16).unwrap_or(0);
            let bounds_key = id.clone();
            let on_click = act(FormatAction::Color((*colour).to_string()));
            div()
                .child(
                    div()
                        .id(gpui::SharedString::from(id))
                        .size(px(18.0))
                        .rounded(px(3.0))
                        .bg(rgb(rgb_value))
                        .border_2()
                        .border_color(rgb(if current {
                            palette.accent
                        } else {
                            palette.border
                        }))
                        .when(off, |d| d.opacity(0.4))
                        .when(!off, |d| {
                            d.cursor_pointer()
                                .on_click(move |ev, window, cx| on_click(ev, window, cx))
                        }),
                )
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(b) = bounds.first() {
                        a11y::set_bounds(&bounds_key, *b);
                    }
                })
        });
        // Ghi chú xem trước của khung đang mở (R7.06): thay font, ký tự thiếu, chữ tràn.
        let session_notes: Vec<crate::text_edit_state::SessionNote> = self
            .text_edit
            .session
            .as_ref()
            .map(|s| s.notes.clone())
            .unwrap_or_default();
        let hint = if let Some(session) = self.text_edit.session.as_ref() {
            if session.committing {
                format!(
                    "{} · {}",
                    i18n::t("textEdit.session.saving"),
                    i18n::t("textEdit.session.hint")
                )
            } else {
                i18n::t("textEdit.session.hint")
            }
        } else if self.text_edit.adding_text {
            i18n::t("textEdit.fmt.addingHint")
        } else if self.text_edit.selection.is_none() {
            i18n::t("textEdit.fmt.pick")
        } else {
            String::new()
        };
        crate::debug::set_format_row(serde_json::json!({
            "locked": off,
            "format": format.as_ref().map(|f| serde_json::json!({
                "fontSize": f.font_size,
                "bold": f.bold,
                "italic": f.italic,
                "align": f.align,
                "indent": f.indent,
                "colour": f.colour,
            })),
            "fonts": font_ids.len(),
            "hint": hint,
            "previewed": self.text_edit.session.as_ref().is_some_and(|s| Some(s.seq) == self.text_preview_seq),
            "notes": session_notes.iter().map(|n| serde_json::json!({
                "tone": if n.tone == crate::text_edit_state::NoteTone::Error { "error" } else { "warn" },
                "text": n.text,
            })).collect::<Vec<_>>(),
        }));
        let sep = || {
            div()
                .w(px(1.0))
                .h(px(20.0))
                .mx(px(4.0))
                .bg(rgb(palette.border))
        };
        let (bold_on, italic_on) = format
            .as_ref()
            .map_or((false, false), |f| (f.bold, f.italic));
        a11y::register(Registered {
            id: "format-row".into(),
            role: "toolbar",
            name: i18n::t("textEdit.fmt.label"),
            disabled: off,
            focused: false,
            hovered: false,
            checked: None,
            value: None,
            bounds: None,
        });
        // Như `.tedit-fmt` của bản Electron: hàng xuống dòng khi cửa sổ hẹp, vùng trang lùi xuống theo.
        let row = div()
            .id("format-row")
            .w_full()
            .min_h(px(ROW_H))
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(4.0))
            .bg(rgb(palette.surface))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                Button::new("fmt-add-text", cx.focus_handle())
                    .label(i18n::t("textEdit.fmt.addText"))
                    .size(ButtonSize::Sm)
                    .variant(if self.text_edit.adding_text {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .disabled(signed)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                let on = !this.text_edit.adding_text;
                                if !on && crate::text_add::has_text(&this.text_edit) {
                                    // D64: tắt công cụ thì ghi khung đang gõ; khung còn tới khi ghi xong.
                                    this.commit_text_draft(cx);
                                    this.text_edit.adding_text = false;
                                } else {
                                    this.text_edit.set_adding_text(on);
                                }
                                // Bàn phím về trang: chữ gõ ngay sau lần bấm đặt khung đi vào khung đó.
                                this.viewer_focus_pending = true;
                                cx.notify();
                            })
                        }
                    }),
            )
            .child(
                Button::new("fmt-edit", cx.focus_handle())
                    .label(i18n::t("textEdit.fmt.edit"))
                    .size(ButtonSize::Sm)
                    .variant(Variant::Primary)
                    .dark(dark)
                    .disabled(self.text_edit.selection.is_none() || busy || signed)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.open_text_session(cx);
                            })
                        }
                    }),
            )
            .child(sep())
            .child(
                div().when(off, |d| d.opacity(0.5)).child(
                    Select::new("fmt-font", i18n::t("textEdit.fmt.font"), font_options)
                        .selected(0)
                        .width(170.0)
                        .max_height(360.0)
                        .dark(dark)
                        .on_change({
                            let entity = entity.clone();
                            move |index, _, cx| {
                                if index == 0 {
                                    return;
                                }
                                if let Some(id) = font_ids.get(index - 1).cloned() {
                                    entity.update(cx, |this, cx| {
                                        this.apply_format(FormatAction::Font(id), cx)
                                    });
                                }
                            }
                        }),
                ),
            )
            .child(
                icon_button(
                    "fmt-smaller",
                    "icons/minus.svg",
                    i18n::t("textEdit.fmt.smaller"),
                    false,
                )
                .on_click(act(FormatAction::Smaller)),
            )
            .child(field(
                "fmt-size",
                i18n::t("textEdit.para.size"),
                self.format_inputs[0].clone(),
                52.0,
            ))
            .child(
                icon_button(
                    "fmt-bigger",
                    "icons/plus.svg",
                    i18n::t("textEdit.fmt.bigger"),
                    false,
                )
                .on_click(act(FormatAction::Bigger)),
            )
            .child(
                icon_button(
                    "fmt-bold",
                    "icons/bold.svg",
                    i18n::t("textEdit.para.bold"),
                    bold_on,
                )
                .on_click(act(FormatAction::Bold)),
            )
            .child(
                icon_button(
                    "fmt-italic",
                    "icons/italic.svg",
                    i18n::t("textEdit.para.italic"),
                    italic_on,
                )
                .on_click(act(FormatAction::Italic)),
            )
            .child(sep())
            .child(
                div().when(off, |d| d.opacity(0.5)).child(
                    Select::new("fmt-align", i18n::t("textEdit.para.align"), align_options)
                        .selected(align_index(format.as_ref()))
                        .width(130.0)
                        .dark(dark)
                        .on_change({
                            let entity = entity.clone();
                            move |index, _, cx| {
                                if index == 0 || index > ALIGNS.len() {
                                    return;
                                }
                                entity.update(cx, |this, cx| {
                                    this.apply_format(FormatAction::Align(index - 1), cx)
                                });
                            }
                        }),
                ),
            )
            .child(field(
                "fmt-indent",
                i18n::t("textEdit.fmt.indent"),
                self.format_inputs[1].clone(),
                52.0,
            ))
            .child(field(
                "fmt-line-spacing",
                i18n::t("textEdit.fmt.lineSpacing"),
                self.format_inputs[2].clone(),
                60.0,
            ))
            .child(sep())
            .children(swatches)
            .child(field(
                "fmt-colour",
                i18n::t("textEdit.para.colour"),
                self.format_inputs[3].clone(),
                80.0,
            ))
            .when(!session_notes.is_empty(), |row| {
                let (warn, danger) = {
                    use chef_theme::{dark as d, light as l};
                    use chef_ui::button::pack;
                    if dark {
                        (pack(d::C_WARNING), pack(d::C_DANGER))
                    } else {
                        (pack(l::C_WARNING), pack(l::C_DANGER))
                    }
                };
                let joined = session_notes
                    .iter()
                    .map(|n| n.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                a11y::register(Registered {
                    id: "fmt-notes".into(),
                    role: "status",
                    name: joined,
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: None,
                    value: None,
                    bounds: None,
                });
                // Ghi chú không bị cắt: thiếu chỗ thì xuống dòng trong hàng (như `.tedit-fmt__notes`).
                row.child(
                    div()
                        .child(
                            div()
                                .id("fmt-notes")
                                .flex()
                                .flex_wrap()
                                .gap(px(8.0))
                                .text_size(px(chef_theme::shared::TEXT_XS))
                                .children(session_notes.iter().map(|n| {
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(rgb(
                                            if n.tone == crate::text_edit_state::NoteTone::Error {
                                                danger
                                            } else {
                                                warn
                                            },
                                        ))
                                        .child(n.text.clone())
                                })),
                        )
                        .flex_grow()
                        .min_w(px(240.0))
                        .on_children_prepainted(|bounds, _, _| {
                            if let Some(b) = bounds.first() {
                                a11y::set_bounds("fmt-notes", *b);
                            }
                        }),
                )
            })
            .child(
                // Gợi ý co lại và bị cắt, không làm hàng xuống dòng: hàng giữ chiều cao khi gợi ý đổi
                // (mở khung, bỏ chọn), trang không nhảy.
                div()
                    .id("fmt-hint")
                    .flex_grow()
                    .flex_basis(px(0.0))
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(chef_theme::shared::TEXT_XS))
                    .text_color(rgb(palette.text_2))
                    .child(hint),
            );
        div()
            .w_full()
            .flex_none()
            .child(row)
            .on_children_prepainted(|bounds, _, _| {
                if let Some(b) = bounds.first() {
                    a11y::set_bounds("format-row", *b);
                }
            })
            .into_any_element()
    }

    /// Trạng thái chế độ Sửa chữ cho kênh debug và E2E.
    fn text_edit_debug(&self, lines: Vec<serde_json::Value>, cx: &App) -> serde_json::Value {
        let te = &self.text_edit;
        let mut pages: Vec<usize> = te.lines.keys().copied().collect();
        pages.sort_unstable();
        let selection = te.selection.as_ref().map(|s| {
            serde_json::json!({
                "pageIndex": s.page_index,
                "paragraphId": s.paragraph_id,
                "anchor": s.anchor,
                "caret": s.caret,
                "text": crate::text_replace::selected_text(te),
            })
        });
        let session = te.session.as_ref().map(|s| {
            let input = self.text_session_input.read(cx);
            let (anchor, caret) = input.selected_chars();
            serde_json::json!({
                "pageIndex": s.page_index,
                "paragraphId": s.paragraph_id,
                "original": s.original,
                "text": s.text,
                "committing": s.committing,
                "inputText": input.text(),
                "inputAnchor": anchor,
                "inputCaret": caret,
                "inputRows": input.rows(),
            })
        });
        let draft = te.draft.as_ref().map(|d| {
            let input = self.text_draft_input.read(cx);
            serde_json::json!({
                "pageIndex": d.page_index,
                "x": d.x,
                "y": d.y,
                "text": d.text,
                "inputText": input.text(),
                "committing": self.text_draft_committing,
            })
        });
        serde_json::json!({
            "active": te.active,
            "addingText": te.adding_text,
            "draft": draft,
            "reading": self.text_reading.as_ref().map(|(_, page)| *page),
            "linesPages": pages,
            "selection": selection,
            "session": session,
            "lines": lines,
        })
    }

    fn begin_object_hit(&mut self, ev_position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        let Some((page_index, point)) = self.point_to_page(ev_position) else {
            self.object_sel = None;
            cx.notify();
            return;
        };
        let skip_text = self.text_edit.active;
        self.begin_edit(
            EditOperation::HitObject {
                page_index,
                point,
                skip_text,
            },
            cx,
        );
    }

    fn object_delete(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.object_sel.take() else {
            return;
        };
        self.object_rehit = None;
        self.begin_edit(
            EditOperation::DrawShape {
                op_id: "content.delete",
                params: crate::objects::delete_params(&sel.id),
            },
            cx,
        );
    }

    /// Ctrl+Shift+Delete: gỡ đối tượng đã chọn và mọi đối tượng giống nó trên các trang (R5.41).
    fn object_remove_similar(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.object_sel.take() else {
            return;
        };
        self.object_rehit = None;
        self.begin_edit(
            EditOperation::DrawShape {
                op_id: "content.removeSimilar",
                params: crate::objects::remove_similar_params(sel.page_index, &sel.id),
            },
            cx,
        );
    }

    fn object_nudge(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let Some(sel) = self.object_sel.clone() else {
            return;
        };
        let center = sel.center();
        self.object_rehit = Some((sel.page_index, [center[0] + dx, center[1] + dy]));
        self.begin_edit(
            EditOperation::DrawShape {
                op_id: "content.move",
                params: crate::objects::move_params(&sel.id, dx, dy),
            },
            cx,
        );
    }

    fn object_reorder(&mut self, order: crate::objects::Order, cx: &mut Context<Self>) {
        let Some(sel) = self.object_sel.clone() else {
            return;
        };
        self.object_rehit = Some((sel.page_index, sel.center()));
        self.begin_edit(
            EditOperation::DrawShape {
                op_id: "content.reorder",
                params: crate::objects::reorder_params(&sel.id, order),
            },
            cx,
        );
    }
    fn toggle_draw_menu(&mut self, cx: &mut Context<Self>) {
        self.draw_menu_open = !self.draw_menu_open;
        if self.draw_menu_open {
            self.toolbar_more_at = None;
        }
        cx.notify();
    }

    fn select_draw_tool(&mut self, tool: Option<crate::draw::Tool>, cx: &mut Context<Self>) {
        if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
            return;
        }
        self.draw_tool = tool;
        self.draw_gesture = None;
        if tool.is_some() {
            self.insert_image = None;
            self.insert_image_drag = None;
            self.forms_drawing = false;
            self.forms_draw_drag = None;
            self.selection = None;
            self.object_mode = false;
            crate::edit_mode::leave(&mut self.text_edit);
            self.object_sel = None;
        }
        self.draw_menu_open = false;
        cx.notify();
    }

    fn draw_tool_label(&self) -> String {
        match self.draw_tool {
            Some(crate::draw::Tool::Rectangle) => i18n::t("draw.rectangle"),
            Some(crate::draw::Tool::Line) => i18n::t("draw.line"),
            Some(crate::draw::Tool::Arrow) => i18n::t("draw.arrow"),
            Some(crate::draw::Tool::Ellipse) => i18n::t("draw.ellipse"),
            Some(crate::draw::Tool::Pen) => i18n::t("draw.pen"),
            Some(crate::draw::Tool::Erase) => i18n::t("draw.erase"),
            None => i18n::t("draw.tool"),
        }
    }

    fn set_draw_color(&mut self, hex: &'static str, cx: &mut Context<Self>) {
        self.draw_color = hex.to_string();
        cx.notify();
    }

    fn set_draw_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.draw_width = width;
        cx.notify();
    }

    fn draw_color_rgb(hex: &str) -> u32 {
        match hex {
            "#1565C0" => 0x1565c0,
            "#2E7D32" => 0x2e7d32,
            "#111113" => 0x111113,
            "#B7791F" => 0xb7791f,
            _ => 0xe53935,
        }
    }

    fn draw_popover(&self, dark: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::theme::palette(dark);
        let entity = cx.entity();
        let tools: [(Option<crate::draw::Tool>, &str, &str); 7] = [
            (
                Some(crate::draw::Tool::Rectangle),
                "draw.rectangle",
                "icons/square.svg",
            ),
            (
                Some(crate::draw::Tool::Line),
                "draw.line",
                "icons/minus.svg",
            ),
            (
                Some(crate::draw::Tool::Arrow),
                "draw.arrow",
                "icons/arrow-right.svg",
            ),
            (
                Some(crate::draw::Tool::Ellipse),
                "draw.ellipse",
                "icons/circle-minus.svg",
            ),
            (
                Some(crate::draw::Tool::Pen),
                "draw.pen",
                "icons/pen-line.svg",
            ),
            (
                Some(crate::draw::Tool::Erase),
                "draw.erase",
                "icons/eraser.svg",
            ),
            (None, "draw.off", "icons/circle-x.svg"),
        ];
        let colors: [(&str, u32, &str); 5] = [
            ("#E53935", 0xe53935, "Đỏ"),
            ("#1565C0", 0x1565c0, "Xanh dương"),
            ("#2E7D32", 0x2e7d32, "Xanh lá"),
            ("#B7791F", 0xb7791f, "Vàng hổ phách"),
            ("#111113", 0x111113, "Đen"),
        ];
        let widths: [f32; 4] = [1.0, 2.0, 4.0, 6.0];

        let mut tool_grid = div().flex().flex_wrap().gap(px(4.));
        for (idx, (tool, key, icon)) in tools.into_iter().enumerate() {
            let active = self.draw_tool == tool;
            let e = entity.clone();
            tool_grid = tool_grid.child(
                Button::new(("draw-opt", idx as u32), cx.focus_handle())
                    .icon(icon)
                    .label(i18n::t(key))
                    .size(ButtonSize::Sm)
                    .variant(if active {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        e.update(cx, |this, cx| this.select_draw_tool(tool, cx));
                    }),
            );
        }

        let mut swatch_row = div().flex().flex_row().items_center().gap(px(6.));
        for (idx, (hex_str, rgb_val, label)) in colors.into_iter().enumerate() {
            let active = self.draw_color.eq_ignore_ascii_case(hex_str);
            let e = entity.clone();
            let swatch_id = format!("draw-swatch-{idx}");
            a11y::register(Registered {
                id: swatch_id.clone(),
                role: "button",
                name: label.to_string(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: Some(if active { "true" } else { "false" }),
                value: None,
                bounds: None,
            });
            let swatch_key = swatch_id.clone();
            let swatch = div()
                .flex_none()
                .child(
                    div()
                        .id(("draw-swatch", idx as u32))
                        .w(px(24.))
                        .h(px(24.))
                        .rounded(px(999.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_2()
                        .border_color(rgb(if active {
                            palette.accent
                        } else {
                            palette.border
                        }))
                        .on_click(move |_, _, cx| {
                            e.update(cx, |this, cx| this.set_draw_color(hex_str, cx));
                        })
                        .child(
                            div()
                                .w(px(16.))
                                .h(px(16.))
                                .rounded(px(999.))
                                .bg(rgb(rgb_val)),
                        ),
                )
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(b) = bounds.first() {
                        a11y::set_bounds(&swatch_key, *b);
                    }
                });
            swatch_row = swatch_row.child(
                chef_ui::tooltip::Tooltip::new(("draw-swatch-tip", idx as u32), label, swatch)
                    .dark(dark),
            );
        }

        let mut width_row = div().flex().flex_row().items_center().gap(px(4.));
        for (idx, w) in widths.into_iter().enumerate() {
            let active = (self.draw_width - w).abs() < 0.25;
            let e = entity.clone();
            width_row = width_row.child(
                Button::new(("draw-w", idx as u32), cx.focus_handle())
                    .label(format!("{} px", w as u32))
                    .size(ButtonSize::Sm)
                    .variant(if active {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .on_click(move |_, _, cx| {
                        e.update(cx, |this, cx| this.set_draw_width(w, cx));
                    }),
            );
        }

        div()
            .id("draw-popover")
            .w(px(288.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.surface))
            .text_color(rgb(palette.text))
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("draw.tool")),
            )
            .child(tool_grid)
            .child(div().w_full().h(px(1.)).bg(rgb(palette.border)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(chef_theme::shared::TEXT_SM))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text_2))
                            .child(i18n::t("draw.color")),
                    )
                    .child(swatch_row),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(chef_theme::shared::TEXT_SM))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text_2))
                            .child(i18n::t("draw.width")),
                    )
                    .child(width_row),
            )
    }

    fn finish_draw_gesture(&mut self, cx: &mut Context<Self>) {
        let Some(gesture) = self.draw_gesture.take() else {
            return;
        };
        if gesture.generation != self.document_generation || gesture.drag_distance() < 2.0 {
            cx.notify();
            return;
        }
        let Some(tool) = self.draw_tool else {
            cx.notify();
            return;
        };
        match crate::draw::operation_params(
            tool,
            gesture.page_index,
            &gesture,
            &self.draw_color,
            self.draw_width,
        ) {
            Ok((op_id, params)) => self.begin_edit(EditOperation::DrawShape { op_id, params }, cx),
            Err(error) => self.message = Some(error),
        }
        cx.notify();
    }

    fn point_on_page(&self, page: usize, pos: Point<Pixels>) -> Option<[f32; 2]> {
        let layout = self.layout.as_ref()?;
        let (vw, _) = self.viewport;
        let (left, top, _, _) =
            self.content_bounds
                .get()
                .unwrap_or((SIDEBAR_WIDTH, TOOLBAR_H, 0.0, 0.0));
        let (x, y) = (pos.x.as_f32() - left, pos.y.as_f32() - top);
        let zoom = layout.zoom();
        let (page_view_width, _) = layout.page_px(page);
        let (page_left, page_top) = self
            .spread
            .as_ref()
            .and_then(|spread| spread.page_rect(page, (vw - SIDEBAR_WIDTH).max(1.0)))
            .map(|rect| (rect.x, rect.y - self.scroll_y))
            .unwrap_or_else(|| {
                (
                    ((vw - page_view_width) / 2.0).max(0.0),
                    layout.page_top(page) - self.scroll_y,
                )
            });
        let view_x = (x - page_left) / zoom;
        let view_y = (y - page_top) / zoom;
        let (page_width, page_height) = self.page_sizes.get(page).copied()?;
        let (display_x, display_y) =
            display_to_pdf(view_x, view_y, page_width, page_height, self.view_rotation);
        Some([display_x, display_y])
    }

    fn pdf_point_to_view(&self, page: usize, px: f32, py: f32) -> (f32, f32) {
        let (width, height) = self.page_sizes.get(page).copied().unwrap_or((0.0, 0.0));
        match self.view_rotation % 4 {
            1 => (height - py, px),
            2 => (width - px, height - py),
            3 => (py, width - px),
            _ => (px, py),
        }
    }

    fn rect_to_view(
        &self,
        page: usize,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    ) -> (f32, f32, f32, f32) {
        let (width, height) = self.page_sizes.get(page).copied().unwrap_or((0.0, 0.0));
        pdf_rect_to_view(left, top, right, bottom, width, height, self.view_rotation)
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.focused_form_widget = None;
        if self.forms_drawing {
            if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
                return;
            }
            self.selection = None;
            self.dragging = false;
            self.message = None;
            self.forms_draw_drag = self.point_to_page(ev.position).map(|(page_index, point)| {
                crate::forms_create::FormDrawDrag {
                    generation: self.document_generation,
                    page_index,
                    start: point,
                    cur: point,
                }
            });
            cx.notify();
            return;
        }
        if self.insert_image.is_some() {
            if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
                return;
            }
            self.selection = None;
            self.dragging = false;
            self.insert_image_drag = self.point_to_page(ev.position).map(|(page_index, point)| {
                crate::insert_image::ImageDrag {
                    generation: self.document_generation,
                    page_index,
                    start: point,
                    cur: point,
                }
            });
            cx.notify();
            return;
        }
        if self.object_mode {
            if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
                return;
            }
            self.selection = None;
            self.dragging = false;
            if self.start_object_handle_drag(ev, cx) {
                return;
            }
            self.object_drag = None;
            self.begin_object_hit(ev.position, cx);
            cx.notify();
            return;
        }
        if self.text_edit.active
            || self.text_edit.session.is_some()
            || self.text_edit.draft.is_some()
        {
            if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
                return;
            }
            self.text_edit_mouse_down(ev, cx);
            if std::mem::take(&mut self.text_draft_focus_now) {
                let focus = self.text_draft_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                // Lần bấm còn xử lý tiếp (nhả chuột…) có thể trả tiêu điểm về viewer: đặt lại sau khung vẽ tới.
                self.text_draft_focus_pending = true;
            }
            return;
        }
        if self.draw_tool.is_some() {
            if self.operation_pending || self.switch_rx.is_some() || self.edit_blocked {
                return;
            }
            self.selection = None;
            self.dragging = false;
            self.draw_gesture =
                self.point_to_page(ev.position)
                    .map(|(page_index, point)| crate::draw::Gesture {
                        generation: self.document_generation,
                        page_index,
                        start: point,
                        end: point,
                        points: vec![point],
                    });
            cx.notify();
            return;
        }
        if !self.links.is_empty()
            && let Some((page, point)) = self.point_to_page(ev.position)
            && let Some(link) = crate::links::link_at_point(&self.links, page, point).cloned()
        {
            self.selection = None;
            self.dragging = false;
            self.activate_link(&link, cx);
            return;
        }
        self.selection = self.point_to_char(ev.position).map(|p| Selection {
            anchor: p,
            focus: p,
        });
        self.dragging = self.selection.is_some();
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.text_dragging {
            if ev.pressed_button == Some(MouseButton::Left) {
                self.text_edit_mouse_move(ev, cx);
            } else {
                self.text_dragging = false;
            }
            return;
        }
        if let Some(drag) = self.forms_draw_drag.as_ref() {
            if drag.generation != self.document_generation {
                self.forms_draw_drag = None;
                cx.notify();
                return;
            }
            let page_index = drag.page_index;
            if let Some(point) = self.point_on_page(page_index, ev.position)
                && let Some(drag) = self.forms_draw_drag.as_mut()
            {
                drag.cur = point;
                cx.notify();
            }
            return;
        }
        if let Some(drag) = self.insert_image_drag.as_ref() {
            if drag.generation != self.document_generation {
                self.insert_image_drag = None;
                cx.notify();
                return;
            }
            let page_index = drag.page_index;
            if let Some(point) = self.point_on_page(page_index, ev.position)
                && let Some(drag) = self.insert_image_drag.as_mut()
            {
                drag.cur = point;
                cx.notify();
            }
            return;
        }
        if let Some(drag) = self.object_drag.as_ref() {
            if drag.generation != self.document_generation {
                self.object_drag = None;
                cx.notify();
                return;
            }
            let page_index = drag.sel.page_index;
            let zoom = self.layout.as_ref().map_or(1.0, Layout::zoom).max(0.1);
            if let Some(point) = self.point_on_page(page_index, ev.position)
                && let Some(drag) = self.object_drag.as_mut()
            {
                drag.cur = point;
                drag.shift = ev.modifiers.shift;
                let dist_px =
                    (drag.cur[0] - drag.start[0]).hypot(drag.cur[1] - drag.start[1]) * zoom;
                if dist_px > 2.0 {
                    drag.moved = true;
                }
                cx.notify();
            }
            return;
        }
        if self.draw_gesture.is_some() {
            if self
                .draw_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.generation != self.document_generation)
            {
                self.draw_gesture = None;
                cx.notify();
                return;
            }
            if let Some((page_index, point)) = self.point_to_page(ev.position)
                && let Some(gesture) = self.draw_gesture.as_mut()
                && page_index == gesture.page_index
            {
                gesture.end = point;
                if self.draw_tool == Some(crate::draw::Tool::Pen)
                    && gesture.points.len() < 2048
                    && gesture
                        .points
                        .last()
                        .is_none_or(|previous| crate::draw::distance(*previous, point) >= 1.5)
                {
                    gesture.points.push(point);
                }
                cx.notify();
            }
            return;
        }
        if !self.dragging {
            if !self.object_mode && self.draw_tool.is_none() && !self.links.is_empty() {
                let next = self
                    .point_to_page(ev.position)
                    .and_then(|(page, point)| crate::links::link_at_point(&self.links, page, point))
                    .map(|link| link.id.clone());
                if next != self.hovered_link {
                    self.hovered_link = next;
                    cx.notify();
                }
            }
            return;
        }
        if let Some(p) = self.point_to_char(ev.position) {
            if let Some(sel) = self.selection.as_mut() {
                sel.focus = p;
            }
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_dragging {
            self.text_dragging = false;
            cx.notify();
            return;
        }
        if let Some(mut drag) = self.forms_draw_drag.take() {
            if drag.generation != self.document_generation {
                cx.notify();
                return;
            }
            if let Some(point) = self.point_on_page(drag.page_index, ev.position) {
                drag.cur = point;
            }
            if !drag.is_valid_size() {
                self.message = Some(i18n::t("forms.issues.rect"));
                cx.notify();
                return;
            }
            self.forms_drawing = false;
            self.open_forms_create_form(
                crate::forms_create::PendingFormRect {
                    page_index: drag.page_index,
                    rect: drag.rect(),
                },
                cx,
            );
            return;
        }
        if let Some(mut drag) = self.insert_image_drag.take() {
            let placement = self.insert_image.take();
            if drag.generation != self.document_generation {
                cx.notify();
                return;
            }
            if let Some(point) = self.point_on_page(drag.page_index, ev.position) {
                drag.cur = point;
            }
            if placement.as_ref().is_some_and(|p| p.for_signature) {
                let height = self
                    .page_sizes
                    .get(drag.page_index)
                    .map_or(0.0, |size| f64::from(size.1));
                let rect = crate::insert_image::normalized_rect(drag.start, drag.cur, None);
                match crate::sign_dialogs::dragged_user_rect(rect, height) {
                    Some(user) => {
                        self.sign_box = Some((self.document_generation, drag.page_index, user));
                        self.message = None;
                        if let Some(index) = crate::custom_dialogs::CUSTOM
                            .iter()
                            .position(|spec| spec.kind == crate::custom_dialogs::Custom::SignDoc)
                        {
                            self.open_process(ProcessKind::Custom(index), window, cx);
                        }
                    }
                    None => self.message = Some(i18n::t("signDoc.boxTooSmall")),
                }
                cx.notify();
                return;
            }
            if let Some(placement) = placement {
                let rect = crate::insert_image::normalized_rect(
                    drag.start,
                    drag.cur,
                    placement.natural_size,
                );
                match crate::insert_image::add_image_params(drag.page_index, rect, &placement.path)
                {
                    Ok(params) => self.begin_edit(
                        EditOperation::DrawShape {
                            op_id: "overlay.addImage",
                            params,
                        },
                        cx,
                    ),
                    Err(error) => self.message = Some(error),
                }
            }
            cx.notify();
            return;
        }
        if let Some(mut drag) = self.object_drag.take() {
            if drag.generation != self.document_generation {
                cx.notify();
                return;
            }
            let zoom = self.layout.as_ref().map_or(1.0, Layout::zoom).max(0.1);
            if let Some(point) = self.point_on_page(drag.sel.page_index, ev.position) {
                drag.cur = point;
                drag.shift = ev.modifiers.shift;
                let dist_px =
                    (drag.cur[0] - drag.start[0]).hypot(drag.cur[1] - drag.start[1]) * zoom;
                if dist_px > 2.0 {
                    drag.moved = true;
                }
            }
            if !drag.moved {
                cx.notify();
                return;
            }
            let sel = drag.sel;
            match drag.handle {
                chef_viewer::handles::Handle::Body => {
                    let dx = drag.cur[0] - drag.start[0];
                    let dy = drag.cur[1] - drag.start[1];
                    let center = sel.center();
                    self.object_rehit = Some((sel.page_index, [center[0] + dx, center[1] + dy]));
                    self.begin_edit(
                        EditOperation::DrawShape {
                            op_id: "content.move",
                            params: crate::objects::move_params(&sel.id, dx, dy),
                        },
                        cx,
                    );
                }
                chef_viewer::handles::Handle::Rotate => {
                    let angle = chef_viewer::handles::rotation_angle(
                        sel.bbox, drag.start, drag.cur, drag.shift,
                    );
                    let matrix = chef_viewer::handles::rotate_matrix(
                        sel.bbox,
                        sel.bbox_user,
                        angle,
                        sel.page_rotation,
                    );
                    self.object_rehit = Some((sel.page_index, sel.center()));
                    self.begin_edit(
                        EditOperation::DrawShape {
                            op_id: "content.transform",
                            params: crate::objects::transform_params(&sel.id, matrix),
                        },
                        cx,
                    );
                }
                handle => {
                    let new_disp =
                        chef_viewer::handles::resized_bbox(sel.bbox, handle, drag.cur, drag.shift);
                    let matrix = chef_viewer::handles::resize_matrix(
                        sel.bbox,
                        sel.bbox_user,
                        new_disp,
                        sel.page_rotation,
                    );
                    self.object_rehit = Some((
                        sel.page_index,
                        [
                            (new_disp[0] + new_disp[2]) * 0.5,
                            (new_disp[1] + new_disp[3]) * 0.5,
                        ],
                    ));
                    self.begin_edit(
                        EditOperation::DrawShape {
                            op_id: "content.transform",
                            params: crate::objects::transform_params(&sel.id, matrix),
                        },
                        cx,
                    );
                }
            }
            return;
        }
        if self.draw_gesture.is_some() {
            if let Some((page_index, point)) = self.point_to_page(ev.position)
                && let Some(gesture) = self.draw_gesture.as_mut()
                && page_index == gesture.page_index
            {
                gesture.end = point;
                if self.draw_tool == Some(crate::draw::Tool::Pen)
                    && gesture.points.len() < 2048
                    && gesture
                        .points
                        .last()
                        .is_none_or(|previous| crate::draw::distance(*previous, point) >= 1.5)
                {
                    gesture.points.push(point);
                }
            }
            self.finish_draw_gesture(cx);
            return;
        }
        self.dragging = false;
    }

    /// Ctrl+A: chọn toàn bộ chữ của trang nhìn thấy đầu tiên.
    fn select_all_text(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let first = self
            .spread
            .as_ref()
            .and_then(|s| {
                fit_anchor_page(
                    s,
                    self.scroll_y,
                    self.content_height(),
                    (self.viewport.0 - SIDEBAR_WIDTH).max(1.0),
                )
            })
            .or_else(|| layout.visible(self.scroll_y, self.content_height()).next());
        if let Some(page) = first
            && let Some(text) = self.text_of(page)
            && let Some(last) = text.chars.len().checked_sub(1)
        {
            self.selection = Some(Selection {
                anchor: (page, 0),
                focus: (page, last),
            });
        }
        cx.notify();
    }

    fn select_all_text_document(&mut self, cx: &mut Context<Self>) {
        let Some(last_page) = self.page_sizes.len().checked_sub(1) else {
            return;
        };
        let first = (0..=last_page).find_map(|page| {
            self.text_of(page)
                .and_then(|text| (!text.chars.is_empty()).then_some((page, 0)))
        });
        let last = (0..=last_page).rev().find_map(|page| {
            self.text_of(page)
                .and_then(|text| text.chars.len().checked_sub(1).map(|index| (page, index)))
        });
        if let (Some(anchor), Some(focus)) = (first, last) {
            self.selection = Some(Selection { anchor, focus });
            cx.notify();
        }
    }

    /// Ctrl+C: đưa chữ đã chọn lên clipboard (Unicode). Xuống dòng khi sang dòng mới, và giữa các trang.
    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.selection else {
            return;
        };
        let ((first_page, first), (last_page, last)) = sel.ordered();
        let mut out = String::new();
        for page in first_page..=last_page {
            let Some(text) = self.text_of(page) else {
                return;
            };
            let start = if page == first_page { first } else { 0 };
            let end = if page == last_page {
                (last + 1).min(text.chars.len())
            } else {
                text.chars.len()
            };
            let mut prev: Option<CharBox> = None;
            // Bỏ ký tự xuống dòng pdfium tự chèn: dòng được tách theo hình học ở dưới, giữ cả hai
            // thì mỗi dòng copy ra kèm thêm một dòng trống.
            let glyphs = text.chars.get(start..end).unwrap_or(&[]).iter();
            for cb in glyphs.filter(|cb| !chef_pdf::text::is_line_break(cb.ch)) {
                if prev.as_ref().is_some_and(|p| new_line(p, cb)) {
                    out.push('\n');
                }
                out.push(cb.ch);
                prev = Some(*cb);
            }
            if page != last_page {
                out.push('\n');
            }
        }
        cx.write_to_clipboard(ClipboardItem::new_string(out));
    }

    fn selected_markup_rects(&mut self) -> Result<Vec<(usize, Vec<chef_pdf::text::Rect>)>, String> {
        let Some(selection) = self.selection else {
            return Err(i18n::t("annots.selectTextFirst"));
        };
        let ((first_page, first), (last_page, last)) = selection.ordered();
        for page_index in first_page..=last_page {
            if self.text_of(page_index).is_none() {
                return Err(i18n::t("editor.coreUnavailable"));
            }
        }
        let page_texts: Vec<_> = (first_page..=last_page)
            .filter_map(|page_index| {
                self.texts
                    .get(&page_index)
                    .map(|text| (page_index, text.chars.as_slice()))
            })
            .collect();
        crate::annots::selected_rects_across_pages(
            &page_texts,
            (first_page, first),
            (last_page, last),
        )
        .map_err(|_| i18n::t("annots.selectTextFirst"))
    }

    fn begin_text_markup(&mut self, kind: crate::annots::MarkupKind, cx: &mut Context<Self>) {
        let pages = match self.selected_markup_rects() {
            Ok(selection) => selection,
            Err(message) => {
                self.message = Some(message);
                cx.notify();
                return;
            }
        };
        let highlight = theme::palette(theme::is_dark(self.settings.read(cx).mode())).highlight;
        match crate::annots::add_text_markup_pages_params(kind, &pages, highlight) {
            Ok(params) => self.begin_edit(EditOperation::Markup { params }, cx),
            Err(_) => {
                self.message = Some(i18n::t("annots.selectTextFirst"));
                cx.notify();
            }
        }
    }

    fn begin_change_text_markup_color(
        &mut self,
        kind: crate::annots::MarkupKind,
        cx: &mut Context<Self>,
    ) {
        let pages = match self.selected_markup_rects() {
            Ok(selection) => selection,
            Err(message) => {
                self.message = Some(message);
                cx.notify();
                return;
            }
        };
        self.begin_edit(
            EditOperation::MarkupColor {
                kind,
                pages,
                color_rgba: 0xFF8A00FF,
            },
            cx,
        );
    }

    fn scanning(&self) -> bool {
        match &self.layout {
            Some(layout) => self.find.scanning(layout.page_count()),
            None => false,
        }
    }

    /// Chiều cao vùng trang, trừ thanh tìm kiếm và thanh dưới.
    fn content_height(&self) -> f32 {
        (self.viewport.1 - TOOLBAR_H - FOOTER_H).max(0.0)
    }

    fn scroll_by(&mut self, dy: f32) {
        let vh = self.content_height();
        if let Some(layout) = &self.layout {
            self.scroll_y = self.spread.as_ref().map_or_else(
                || layout.clamp_scroll(self.scroll_y - dy, vh),
                |s| s.clamp_scroll(self.scroll_y - dy, vh),
            );
        }
    }

    /// Đọc chữ của vài trang đều nhau để biết tài liệu có chữ, không có chữ hay hỗn hợp.
    /// Không đọc cả file: tối đa `SAMPLE_PAGES` trang.
    fn sample_kind(&self, doc: DocId, count: usize) -> Option<DocKind> {
        if count == 0 {
            return None;
        }
        let n = SAMPLE_PAGES.min(count);
        let mut with_text = 0;
        for j in 0..n {
            let index = if n == 1 { 0 } else { j * (count - 1) / (n - 1) };
            let text = self
                .call(|id, reply| Job::PageText {
                    id,
                    doc,
                    index,
                    reply,
                })
                .ok()?;
            if !text.chars.is_empty() {
                with_text += 1;
            }
        }
        Some(match with_text {
            n_text if n_text == n => DocKind::Text,
            0 => DocKind::Scan,
            _ => DocKind::Mixed,
        })
    }

    /// Bật hoặc tắt đọc ban đêm. Bỏ cache bitmap trang để vẽ lại theo chế độ mới.
    fn toggle_night(&mut self) {
        self.night = !self.night;
        self.cache_clear_owner();
        crate::debug::set_night(self.night);
    }

    /// Đặt zoom và giữ nguyên điểm ở giữa vùng nhìn (trên trang) sau khi đổi.
    fn set_zoom(&mut self, zoom: f32) {
        self.draw_gesture = None;
        let vh = self.content_height();
        let Some(layout) = self.layout.as_mut() else {
            return;
        };
        let zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        let old = layout.zoom();
        if (zoom - old).abs() < 1e-6 {
            self.fit_width = false;
            self.fit_page = false;
            return;
        }
        let anchor = self.spread.as_ref().and_then(|spread| {
            let center = self.scroll_y + vh / 2.0;
            let width = (self.viewport.0 - SIDEBAR_WIDTH).max(1.0);
            let page = fit_anchor_page(spread, self.scroll_y, vh, width)?;
            let rect = spread.page_rect(page, width)?;
            Some((
                page,
                ((center - rect.y) / rect.height.max(1.0)).clamp(0.0, 1.0),
            ))
        });
        layout.set_zoom(zoom);
        if let Some(spread) = self.spread.as_mut() {
            spread.set_zoom(zoom);
        }
        self.scroll_y = if self.page_mode == PageMode::Slideshow {
            anchor
                .and_then(|(p, _)| self.spread.as_ref().and_then(|s| s.page_scroll(p)))
                .unwrap_or(self.scroll_y)
        } else if let (Some(spread), Some((page, fraction))) = (self.spread.as_ref(), anchor) {
            let center = spread
                .page_rect(page, (self.viewport.0 - SIDEBAR_WIDTH).max(1.0))
                .map(|r| r.y + fraction * r.height)
                .unwrap_or(self.scroll_y + vh / 2.0);
            spread.clamp_scroll(center - vh / 2.0, vh)
        } else {
            layout.clamp_scroll((self.scroll_y + vh / 2.0) / old * zoom - vh / 2.0, vh)
        };
        self.fit_width = false;
        self.fit_page = false;
    }

    fn zoom_by(&mut self, factor: f32) {
        if let Some(zoom) = self.layout.as_ref().map(|l| l.zoom()) {
            self.set_zoom(zoom * factor);
        }
    }

    /// Ctrl+0: trở về vừa chiều rộng.
    fn reset_zoom(&mut self) {
        self.fit_width = self.page_mode != PageMode::Slideshow;
        self.fit_page = false;
    }

    fn fit_to_page(&mut self) {
        let page = self
            .spread
            .as_ref()
            .and_then(|s| {
                s.visible_pages(self.scroll_y, self.content_height())
                    .first()
                    .copied()
            })
            .unwrap_or(0);
        let (vw, _) = self.viewport;
        let zoom = self.fit_group_zoom(page, (vw - SIDEBAR_WIDTH).max(1.0), self.content_height());
        self.fit_width = false;
        self.fit_page = true;
        if let Some(top) = self.spread.as_ref().and_then(|s| s.page_scroll(page)) {
            self.scroll_y = top;
        }
        self.set_zoom(zoom);
        if let Some(top) = self.spread.as_ref().and_then(|s| s.page_scroll(page)) {
            self.scroll_y = top;
        }
        self.fit_page = true;
    }

    fn fit_group_zoom(&self, page: usize, viewport_w: f32, viewport_h: f32) -> f32 {
        if self.page_sizes.is_empty() {
            return 1.0;
        }
        let count = self.page_sizes.len();
        let start = match self.page_mode {
            PageMode::Continuous | PageMode::Slideshow => page,
            PageMode::TwoPage => (page / 2) * 2,
            PageMode::Book if page == 0 => 0,
            PageMode::Book => 1 + ((page - 1) / 2) * 2,
        }
        .min(count - 1);
        let end = match self.page_mode {
            PageMode::Continuous | PageMode::Slideshow => start + 1,
            PageMode::TwoPage | PageMode::Book
                if start == 0 && self.page_mode == PageMode::Book =>
            {
                1
            }
            PageMode::TwoPage | PageMode::Book => (start + 2).min(count),
        }
        .min(count);
        let mut width = 0.0_f32;
        let mut height = 0.0_f32;
        for &(raw_w, raw_h) in &self.page_sizes[start..end] {
            let (w, h) = if self.view_rotation % 2 == 1 {
                (raw_h, raw_w)
            } else {
                (raw_w, raw_h)
            };
            width += w;
            height = height.max(h);
        }
        let gap = PAGE_GAP * ((end - start).saturating_sub(1) as f32);
        if width <= 0.0 || height <= 0.0 {
            1.0
        } else {
            ((viewport_w - 2.0 * MARGIN - gap).max(1.0) / width)
                .min((viewport_h - 2.0 * MARGIN).max(1.0) / height)
                .clamp(ZOOM_MIN, ZOOM_MAX)
        }
    }

    fn apply_zoom_percent(&mut self, value: &str, cx: &mut Context<Self>) {
        let value = value.trim().trim_end_matches('%').trim();
        match value.parse::<f32>() {
            Ok(percent) if percent.is_finite() && percent > 0.0 => {
                self.set_zoom(percent / 100.0);
                self.message = None;
            }
            _ => self.message = Some(i18n::t("zoom.invalidPercent")),
        }
        cx.notify();
    }

    fn rotate_view(&mut self, delta: i8, cx: &mut Context<Self>) {
        self.draw_gesture = None;
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let old_zoom = layout.zoom();
        let vh = self.content_height();
        let anchor = self
            .spread
            .as_ref()
            .and_then(|s| s.visible_pages(self.scroll_y, vh).first().copied())
            .map(|page| {
                let top = self
                    .spread
                    .as_ref()
                    .and_then(|s| s.row_top_for_page(page))
                    .unwrap_or(0.0);
                let h = layout.page_px(page).1.max(1.0);
                (page, ((self.scroll_y - top) / h).clamp(0.0, 1.0))
            });
        self.view_rotation = (self.view_rotation as i8 + delta).rem_euclid(4) as u8;
        let sizes = oriented_sizes(&self.page_sizes, self.view_rotation);
        self.layout = Some(Layout::new(sizes.clone(), PAGE_GAP, old_zoom));
        self.spread = Some(SpreadLayout::new(
            sizes.clone(),
            self.page_mode,
            PAGE_GAP,
            PAGE_GAP,
            old_zoom,
        ));
        self.sidebar_layout = Some(SidebarLayout::new(&sizes, THUMBNAIL_WIDTH, THUMBNAIL_GAP));
        self.page_grid = Some(GridLayout::new(&sizes, 2, GRID_CELL_WIDTH, GRID_GAP));
        self.organizer_layout_size = None;
        self.pending.clear();
        self.thumbnail_pending.clear();
        for (_, image) in self.thumbnail_cache.drain() {
            self.to_drop.push(image);
        }
        self.cache_clear_owner();
        self.scroll_y = anchor
            .and_then(|(page, fraction)| {
                self.spread.as_ref().and_then(|s| {
                    s.row_top_for_page(page)
                        .map(|top| top + fraction * self.layout.as_ref().unwrap().page_px(page).1)
                })
            })
            .unwrap_or(0.0);
        cx.notify();
    }

    /// PageDown và PageUp: đưa đầu trang kế (hoặc trước) lên đầu vùng nhìn.
    fn go_page(&mut self, delta: isize) {
        self.draw_gesture = None;
        let vh = self.content_height();
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let current = self
            .spread
            .as_ref()
            .and_then(|s| s.visible_pages(self.scroll_y, vh).first().copied())
            .unwrap_or_else(|| *layout.visible(self.scroll_y, vh).start());
        let last = layout.page_count().saturating_sub(1);
        let target = (current as isize + delta).clamp(0, last as isize) as usize;
        let top = self
            .spread
            .as_ref()
            .and_then(|s| s.page_scroll(target))
            .unwrap_or_else(|| layout.page_top(target));
        self.scroll_y = if self.page_mode == PageMode::Slideshow {
            top
        } else {
            self.spread
                .as_ref()
                .map_or_else(|| layout.clamp_scroll(top, vh), |s| s.clamp_scroll(top, vh))
        };
    }

    fn go_to_page(&mut self, page_index: usize) {
        let vh = self.content_height();
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        if page_index >= layout.page_count() {
            return;
        }
        let top = self
            .spread
            .as_ref()
            .and_then(|s| s.page_scroll(page_index))
            .unwrap_or_else(|| layout.page_top(page_index));
        self.scroll_y = if self.page_mode == PageMode::Slideshow {
            top
        } else {
            self.spread
                .as_ref()
                .map_or_else(|| layout.clamp_scroll(top, vh), |s| s.clamp_scroll(top, vh))
        };
    }

    fn set_page_mode(&mut self, mode: PageMode, cx: &mut Context<Self>) {
        self.draw_gesture = None;
        let viewport_h = self.content_height();
        self.page_mode = mode;
        if let Some(spread) = self.spread.as_mut() {
            spread.set_mode(mode);
            let current = spread
                .visible_pages(self.scroll_y, viewport_h)
                .first()
                .copied()
                .unwrap_or(0);
            let top = spread.page_scroll(current).unwrap_or(0.0);
            self.scroll_y = if mode == PageMode::Slideshow {
                top
            } else {
                spread.clamp_scroll(top, viewport_h)
            };
        }
        self.fit_width = mode != PageMode::Slideshow;
        self.fit_page = false;
        cx.notify();
    }

    fn enter_slideshow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.slideshow_restore_fullscreen = Some(window.is_fullscreen());
        if !window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.set_page_mode(PageMode::Slideshow, cx);
    }
    fn exit_slideshow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_page_mode(PageMode::Continuous, cx);
        if let Some(was_fullscreen) = self.slideshow_restore_fullscreen.take()
            && window.is_fullscreen() != was_fullscreen
        {
            window.toggle_fullscreen();
        }
    }

    /// Ô tìm kiếm trên thanh viewer. Kênh debug đọc nội dung và vùng chọn qua đây.
    pub fn search(&self) -> &Entity<TextInput> {
        &self.search
    }

    /// Tab metadata/lifecycle hooks used by the document host (R2.15).
    pub fn tab_title(&self) -> String {
        self.source_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string())
    }

    pub fn tab_is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn tab_is_busy(&self) -> bool {
        self.operation_pending || self.operation_rx.is_some() || self.switch_rx.is_some()
    }

    pub fn set_tab_closing(&mut self, closing: bool) {
        self.tab_closing = closing;
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, SharedPageCache<Arc<RenderImage>>> {
        self.shared_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cache_len(&self) -> usize {
        self.lock_cache().owner_len(self.cache_owner)
    }

    fn cache_bytes(&self) -> usize {
        self.lock_cache().owner_bytes(self.cache_owner)
    }

    fn cache_get(&self, page: usize) -> Option<Arc<RenderImage>> {
        self.lock_cache().get(self.cache_owner, page).cloned()
    }

    pub(crate) fn debug_cached_page_raster(
        &self,
        page: usize,
    ) -> Result<crate::debug::PageRaster, String> {
        let Some(layout) = self.layout.as_ref() else {
            return Err("viewer chưa có tài liệu/layout".into());
        };
        if page >= layout.page_count() {
            return Err(format!(
                "trang {page} ngoài phạm vi {} trang",
                layout.page_count()
            ));
        }
        if self.stale.contains(&page) {
            return Err(format!("ảnh trang {page} đã stale"));
        }
        if self.pending.contains_key(&page) {
            return Err(format!("trang {page} đang render"));
        }
        let image = self
            .cache_get(page)
            .ok_or_else(|| format!("trang {page} chưa có trong cache"))?;
        let size = image.size(0);
        let width = u32::try_from(size.width.0).map_err(|_| "chiều rộng ảnh không hợp lệ")?;
        let height = u32::try_from(size.height.0).map_err(|_| "chiều cao ảnh không hợp lệ")?;
        let bytes = image
            .as_bytes(0)
            .ok_or_else(|| "cache không có frame 0".to_string())?;
        if bytes.len() != width as usize * height as usize * 4 {
            return Err("kích thước byte ảnh không khớp dimensions".into());
        }
        Ok(crate::debug::PageRaster {
            width,
            height,
            image_id: image.id.0,
            rotation: self.view_rotation,
            night: self.night,
            zoom: layout.zoom(),
            bytes: bytes.to_vec(),
        })
    }

    fn cache_insert(&self, page: usize, image: Arc<RenderImage>, bytes: usize) {
        self.lock_cache()
            .insert(self.cache_owner, page, image, bytes);
    }

    fn cache_remove(&self, page: usize) -> Option<Arc<RenderImage>> {
        self.lock_cache().remove(self.cache_owner, page)
    }

    fn cache_image_ids(&self) -> Vec<(usize, usize)> {
        self.lock_cache()
            .owner_entries(self.cache_owner)
            .into_iter()
            .map(|(page, image)| (page, image.id.0))
            .collect()
    }

    fn cache_clear_owner(&self) {
        self.lock_cache().evict_owner(self.cache_owner);
    }

    fn cache_can_prefetch(&self, estimated_bytes: usize) -> bool {
        self.lock_cache().can_prefetch(estimated_bytes)
    }

    fn drain_shared_drops(&self, window: &mut Window) {
        let drops = self.lock_cache().take_drops();
        for image in drops {
            let _ = window.drop_image(image);
        }
    }

    pub fn split_source(&self, tab_id: crate::tabs::TabId) -> crate::split_pane::SplitSource {
        crate::split_pane::SplitSource {
            tab_id,
            title: self.tab_title(),
            doc_path: self.doc_path.clone(),
            password: self.source_password.clone(),
            generation: self.document_generation,
            night: self.night,
        }
    }

    pub fn tab_cached_pages(&self) -> usize {
        self.cache_len()
    }

    pub fn tab_cached_bytes(&self) -> usize {
        self.cache_bytes()
    }

    pub fn tab_pending_pages(&self) -> usize {
        self.pending.len()
    }

    /// Flush GPU images when a tab becomes inactive while preserving document and editing state.
    pub fn deactivate_tab(&mut self, window: &mut Window) {
        self.pending.clear();
        self.thumbnail_pending.clear();
        self.form_widgets_pending.clear();
        self.hovered_form_widget = None;
        self.focused_form_widget = None;
        self.sidebar_visible.clear();
        crate::debug::set_sidebar_thumbnail_count(0, 0);
        for (_, image) in self.thumbnail_cache.drain() {
            let _ = window.drop_image(image);
        }
        self.cache_clear_owner();
        self.drain_shared_drops(window);
        for image in self.to_drop.drain(..) {
            let _ = window.drop_image(image);
        }
        crate::debug::set_viewer_stats(0, 0, 0);
    }

    pub fn tab_close_target(&self) -> Option<(Arc<Mutex<Supervisor>>, String)> {
        Some((self.supervisor.clone()?, self.session_id.clone()?))
    }

    /// Called by the host only after `session.close` completed successfully.
    pub fn finish_tab_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session_id = None;
        self.password_input
            .update(cx, |input, cx| input.clear_sensitive(cx));
        drop(self.source_password.take());
        crate::debug::set_password(false, false, true, false, true);
        if let Some(doc) = self.doc.take() {
            self.close_render_doc(doc);
        }
        self.form_info = None;
        self.form_widgets.clear();
        self.form_widgets_pending.clear();
        self.hovered_form_widget = None;
        self.focused_form_widget = None;
        self.forms_open = false;
        self.forms_close_on_apply = false;
        self.forms_draft = None;
        self.forms_controls.clear();
        self.forms_focus_field = None;
        self.forms_focus_pending = false;
        self.forms_drawing = false;
        self.forms_draw_drag = None;
        self.forms_create_pending = None;
        self.forms_create_draft = crate::forms_create::CreateFormDraft::default();
        self.forms_flatten_confirm = false;
        crate::debug::set_forms_view(self.forms_view_debug(Vec::new(), None, None));
        self.deactivate_tab(window);
        self.source_path = None;
        self.doc_path = None;
        self.layout = None;
    }

    /// Đưa tiêu điểm vào ô tìm kiếm để gõ được ngay. Gọi ngoài render (sau khi mở cửa sổ).
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        let handle = self.search.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Cuộn theo số màn hình (chiều cao vùng nhìn). Dùng khi đo bộ nhớ trong E2E.
    pub fn scroll_screens(&mut self, screens: f32) {
        let step = self.content_height() * screens;
        self.scroll_by(-step);
    }

    /// Cuộn organizer/sidebar theo số màn hình, dùng bởi kênh debug E2E.
    pub fn scroll_sidebar_screens(&mut self, screens: f32) {
        let height = (self.content_height() - SIDEBAR_HEADER_H).max(1.0);
        self.sidebar_scroll_y = (self.sidebar_scroll_y + screens * height).max(0.0);
    }

    /// Phản ứng với ô tìm: đổi cụm tìm, Enter và Shift+Enter đi tới, Esc xóa.
    fn on_search_event(&mut self, event: TextInputEvent, cx: &mut Context<Self>) {
        match event {
            TextInputEvent::Changed => {
                let query = self.search.read(cx).text().to_string();
                self.find.set_query(&query);
            }
            TextInputEvent::Submit | TextInputEvent::Commit => self.step_find(1),
            TextInputEvent::SubmitBack => self.step_find(-1),
            TextInputEvent::Save => {}
            TextInputEvent::Cancel => {
                self.search.update(cx, |input, cx| input.set_text("", cx));
                self.find.clear();
            }
        }
        cx.notify();
    }

    fn step_find(&mut self, delta: isize) {
        if let Some((page, index)) = self.find.step(delta) {
            self.scroll_to_match(page, index);
        }
    }

    /// Cuộn để dòng đầu của khớp nằm ở một phần ba chiều cao vùng nhìn.
    fn scroll_to_match(&mut self, page: usize, index: usize) {
        let (Some(layout), Some(rect)) = (
            self.layout.as_ref(),
            self.find
                .matches_on(page)
                .get(index)
                .and_then(|boxes| boxes.first()),
        ) else {
            return;
        };
        let vh = self.content_height();
        let (_, top, _, _) = self.rect_to_view(page, rect.left, rect.top, rect.right, rect.bottom);
        let page_top = self
            .spread
            .as_ref()
            .and_then(|s| {
                s.page_rect(page, (self.viewport.0 - SIDEBAR_WIDTH).max(1.0))
                    .map(|r| r.y)
            })
            .unwrap_or_else(|| layout.page_top(page));
        let y = page_top + top * layout.zoom();
        self.scroll_y = self.spread.as_ref().map_or_else(
            || layout.clamp_scroll(y - vh / 3.0, vh),
            |s| s.clamp_scroll(y - vh / 3.0, vh),
        );
    }

    /// Chữ trên nút đếm: "k/N", thêm dấu … khi còn đang quét.
    fn counter_label(&self, scanning: bool) -> String {
        let total = self.find.total();
        let current = self.find.current().map_or(0, |k| k + 1);
        let more = if scanning { "…" } else { "" };
        format!("{current}/{total}{more}")
    }
}

/// Đọc revision PDF trên worker thread; lỗi sau khi Open vẫn đóng handle pdfium.
fn load_revision(handle: &RenderHandle, path: PathBuf) -> Result<(DocId, Vec<(f32, f32)>), String> {
    fn call<R>(
        handle: &RenderHandle,
        make: impl FnOnce(u64, Sender<Reply<R>>) -> Job,
    ) -> Result<R, String> {
        let (tx, rx) = channel();
        let id = handle.next_id();
        handle.send(make(id, tx))?;
        let reply = rx
            .recv()
            .map_err(|_| "luồng pdfium không trả lời".to_string())?;
        if reply.id != id {
            return Err(format!("id trả lời {} không khớp {id}", reply.id));
        }
        reply.result
    }
    let doc = call(handle, |id, reply| Job::Open {
        id,
        path,
        password: None,
        reply,
    })?;
    let sizes = (|| {
        let count = call(handle, |id, reply| Job::PageCount { id, doc, reply })?;
        let mut sizes = Vec::with_capacity(count);
        for index in 0..count {
            sizes.push(call(handle, |id, reply| Job::PageSize {
                id,
                doc,
                index,
                reply,
            })?);
        }
        Ok::<_, String>(sizes)
    })();
    match sizes {
        Ok(sizes) => Ok((doc, sizes)),
        Err(error) => {
            close_render_doc_handle(handle, doc);
            Err(error)
        }
    }
}

fn close_render_doc_handle(handle: &RenderHandle, doc: DocId) {
    let (tx, _rx) = channel();
    let id = handle.next_id();
    let _ = handle.send(Job::Close { id, doc, reply: tx });
}

fn call_error_text(error: CallError) -> String {
    match error {
        CallError::Rpc(value) => {
            // Lỗi sửa chữ có mã riêng (glyph thiếu, đoạn không còn…): nói đúng điều đó (R7.06).
            if let Some(text) = crate::font_fallback::text_error_text(&value) {
                return text;
            }
            let kind = chef_rpc::errors::kind_of(&value);
            i18n::t(&chef_rpc::errors::message_key(kind))
        }
        CallError::Timeout | CallError::Closed | CallError::Io(_) => {
            i18n::t("editor.coreUnavailable")
        }
    }
}

fn close_session_async(supervisor: Arc<Mutex<Supervisor>>, session_id: String) {
    std::thread::spawn(move || {
        let Ok(supervisor) = supervisor.lock() else {
            return;
        };
        if supervisor
            .request(
                "session.close",
                &serde_json::json!({"sessionId":session_id}),
            )
            .is_ok()
        {
            supervisor.session_closed(&session_id);
        }
    });
}

/// Đổi ảnh BGRA của pdfium thành RenderImage của gpui (cũng là BGRA). Trả về ảnh và số byte.
pub(crate) fn to_render_image(
    page: PageImage,
    rotation: u8,
) -> Result<(Arc<RenderImage>, usize), String> {
    let bytes = page.bgra.len();
    let mut buffer = RgbaImage::from_raw(page.width, page.height, page.bgra)
        .ok_or_else(|| "kích thước bitmap không khớp".to_string())?;
    buffer = match rotation % 4 {
        1 => image::imageops::rotate90(&buffer),
        2 => image::imageops::rotate180(&buffer),
        3 => image::imageops::rotate270(&buffer),
        _ => buffer,
    };
    Ok((Arc::new(RenderImage::new(vec![Frame::new(buffer)])), bytes))
}

fn oriented_sizes(sizes: &[(f32, f32)], rotation: u8) -> Vec<(f32, f32)> {
    sizes
        .iter()
        .map(|&(w, h)| if rotation % 2 == 1 { (h, w) } else { (w, h) })
        .collect()
}

fn display_to_pdf(x: f32, y: f32, width: f32, height: f32, rotation: u8) -> (f32, f32) {
    match rotation % 4 {
        1 => (y, height - x),
        2 => (width - x, height - y),
        3 => (width - y, x),
        _ => (x, y),
    }
}

fn pdf_rect_to_view(
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    width: f32,
    height: f32,
    rotation: u8,
) -> (f32, f32, f32, f32) {
    match rotation % 4 {
        1 => (height - bottom, left, height - top, right),
        2 => (width - right, height - bottom, width - left, height - top),
        3 => (top, width - right, bottom, width - left),
        _ => (left, top, right, bottom),
    }
}

fn fit_anchor_page(
    spread: &chef_viewer::spread::SpreadLayout,
    scroll_y: f32,
    viewport_h: f32,
    viewport_w: f32,
) -> Option<usize> {
    let center = scroll_y + viewport_h / 2.0;
    spread
        .visible_pages(scroll_y, viewport_h)
        .into_iter()
        .filter_map(|page| spread.page_rect(page, viewport_w).map(|rect| (page, rect)))
        .min_by(|(_, a), (_, b)| {
            let distance = |r: &chef_viewer::spread::PageRect| {
                if center < r.y {
                    r.y - center
                } else if center > r.y + r.height {
                    center - r.y - r.height
                } else {
                    0.0
                }
            };
            distance(a).total_cmp(&distance(b))
        })
        .map(|(page, _)| page)
}

/// Chữ gõ ngay sau lần bấm mở khung chữ mới (R7.07, lỗi đã biết ở D66). Windows giao chữ cho bộ nhận chữ
/// của khung đã vẽ trước đó; khung mới chưa được vẽ nên chưa có bộ nhận của nó. Khi công cụ Thêm văn bản
/// bật và viewer có tiêu điểm, viewer đăng ký bộ nhận này: chữ đến trước khung vẽ tới đi thẳng vào khung
/// nháp vừa mở. Không có khung nháp thì chữ bị bỏ như trước.
impl gpui::EntityInputHandler for Viewer {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        actual: &mut Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.text_edit.draft.as_ref()?;
        self.text_draft_input.update(cx, |area, cx| {
            area.text_for_range(range, actual, window, cx)
        })
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        self.text_edit.draft.as_ref()?;
        self.text_draft_input.update(cx, |area, cx| {
            area.selected_text_range(ignore_disabled, window, cx)
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.text_edit.draft.as_ref()?;
        let area = self.text_draft_input.clone();
        area.update(cx, |area, cx| area.marked_text_range(window, cx))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_edit.draft.is_some() {
            self.text_draft_input
                .update(cx, |area, cx| area.unmark_text(window, cx));
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text_edit.draft.is_some() && !self.text_draft_committing {
            self.text_draft_input.update(cx, |area, cx| {
                area.replace_text_in_range(range, text, window, cx)
            });
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text_edit.draft.is_some() && !self.text_draft_committing {
            self.text_draft_input.update(cx, |area, cx| {
                area.replace_and_mark_text_in_range(range, text, selected, window, cx)
            });
        }
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        bounds: gpui::Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        self.text_edit.draft.as_ref()?;
        self.text_draft_input.update(cx, |area, cx| {
            area.bounds_for_range(range, bounds, window, cx)
        })
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render_timer = crate::debug::render_timer();
        crate::debug::count_render();
        if !self.appearance_observer_installed {
            self._subscriptions
                .push(cx.observe_window_appearance(window, |this, _window, cx| {
                    if this.settings.read(cx).mode() == Mode::System {
                        cx.notify();
                    }
                }));
            self.appearance_observer_installed = true;
        }
        // Khi chạy trong DocumentHost, host đã gọi `begin_frame` ở đầu khung vẽ để giữ cả điều khiển
        // thanh tab / jobs-toggle lẫn Viewer. Nếu GPUI chỉ vẽ lại riêng Viewer (ví dụ animation frame),
        // mở khung mới và yêu cầu vẽ lại toàn cửa sổ ở nhịp kế tiếp để đồng bộ điều khiển của host.
        if !crate::tabs_host::take_host_frame() {
            chef_ui::a11y::begin_frame(window.scale_factor());
            window.defer(cx, |window, _| window.refresh());
        }
        let vp = window.viewport_size();
        // `viewport` giữ nghĩa cũ (vùng trang cộng sidebar, thanh công cụ, thanh dưới) nhưng lấy từ
        // khung vùng trang đã đo, để phần trừ đi ở các công thức ra đúng kích thước thật.
        self.viewport = match self.content_bounds.get() {
            Some((_, _, w, h)) => (w + SIDEBAR_WIDTH, h + TOOLBAR_H + FOOTER_H),
            None => (vp.width.as_f32(), vp.height.as_f32()),
        };
        self.drain_shared_drops(window);
        for old in self.to_drop.drain(..) {
            let _ = window.drop_image(old);
        }
        let dark = theme::is_dark(self.settings.read(cx).mode());
        crate::debug::set_theme_dark(dark);
        let palette = theme::palette(dark);
        let organizer_hover = if dark {
            chef_ui::button::pack(chef_theme::dark::C_HOVER)
        } else {
            chef_ui::button::pack(chef_theme::light::C_HOVER)
        };
        // Lõi cần nạp lại hoặc tài liệu vừa được ký: chế độ Sửa chữ tự tắt, không kẹt khi nút đã bị vô hiệu.
        let busy = self.edit_busy();
        crate::edit_mode::enforce(&mut self.text_edit, busy);
        if self.text_edit.active {
            let vh = self.content_height();
            let visible: Vec<usize> = match (self.spread.as_ref(), self.layout.as_ref()) {
                (Some(spread), _) => spread.visible_pages(self.scroll_y, vh),
                (None, Some(layout)) => layout.visible(self.scroll_y, vh).collect(),
                _ => Vec::new(),
            };
            self.read_text_lines_if_needed(&visible, cx);
        }
        if self.text_session_focus_pending || self.text_draft_focus_pending {
            let target = if std::mem::take(&mut self.text_draft_focus_pending) {
                &self.text_draft_input
            } else {
                &self.text_session_input
            };
            self.text_session_focus_pending = false;
            let focus = target.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| {
                window.focus(&focus, cx);
                window.refresh();
            });
        }
        crate::debug::set_message(self.message.as_deref());
        let entity = cx.entity();
        if self.viewer_focus_pending {
            self.viewer_focus_pending = false;
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| {
                window.focus(&focus, cx);
                window.refresh();
            });
        }
        if self.password_focus_pending {
            self.password_focus_pending = false;
            // Hộp thoại dựng ở khung này, nên tiêu điểm đặt sau khi khung vẽ xong (defer). Trong E2E cửa sổ
            // không active nên tiêu điểm lập trình không giữ; E2E bấm vào ô trước (xem e2e-native-password).
            let focus = self.password_input.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| {
                window.focus(&focus, cx);
                window.refresh();
            });
        }
        if self.bookmark_focus_pending {
            self.bookmark_focus_pending = false;
            let focus = self.bookmark_title.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| {
                window.focus(&focus, cx);
                window.refresh();
            });
        }
        crate::debug::set_password(
            self.password_open,
            self.password_wrong,
            self.password_input.read(cx).text().is_empty(),
            self.source_password.is_some(),
            self.password_input.read(cx).is_secure(),
        );
        let password_dialog = if self.password_open {
            let name = self
                .password_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dismiss_entity = entity.clone();
            let open_entity = entity.clone();
            Some(password::build(
                &name,
                self.password_wrong,
                dark,
                &self.password_input,
                &self.password_handles,
                move |window, cx| {
                    dismiss_entity.update(cx, |this, cx| this.close_password(window, cx));
                },
                move |_window, cx| {
                    open_entity.update(cx, |this, cx| this.submit_password(cx));
                },
            ))
        } else {
            None
        };
        let process_dialog = self.process_host.as_ref().map(|host| host.view.clone());
        let props_dialog = if self.props_open {
            self.props_view.as_ref().map(|view| {
                crate::debug::set_properties(Some(properties::to_json(view)));
                let close_entity = entity.clone();
                properties::build(
                    view,
                    dark,
                    self.props_close.clone(),
                    self.focus.clone(),
                    move |window, cx| {
                        close_entity.update(cx, |this, cx| this.close_properties(window, cx));
                    },
                )
            })
        } else {
            crate::debug::set_properties(None);
            None
        };
        let bookmark_dialog = self.bookmark_draft.as_ref().map(|draft| {
            let rows = draft.rows();
            let selected = draft.selected_path.clone();
            let list = if rows.is_empty() {
                div()
                    .id("bookmarks-empty")
                    .w_full()
                    .py(px(24.))
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("bookmarks.empty"))
            } else {
                div()
                    .id("bookmarks-list")
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .w_full()
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .on_drop(cx.listener(|this, drag: &BookmarkDrag, _window, cx| {
                        this.drop_bookmark(drag, cx);
                    }))
                    .children(rows.into_iter().map(|row| {
                        let path = row.path.clone();
                        let drag_path = path.clone();
                        let target_path = path.clone();
                        let label = format!(
                            "{}{}{}",
                            "  ".repeat(row.depth),
                            row.title,
                            row.page
                                .map(|page| format!("  · {}", page + 1))
                                .unwrap_or_default()
                        );
                        let is_selected = selected.as_ref() == Some(&path);
                        let is_drop_target = self
                            .bookmark_drag_target
                            .as_ref()
                            .is_some_and(|(target, _)| target == &path);
                        let row_entity = entity.clone();
                        let row = Button::new(
                            format!(
                                "bookmark-row-{}",
                                path.iter()
                                    .map(usize::to_string)
                                    .collect::<Vec<_>>()
                                    .join("-"),
                            ),
                            cx.focus_handle(),
                        )
                        .label(label)
                        .variant(if is_selected {
                            Variant::Secondary
                        } else {
                            Variant::Ghost
                        })
                        .dark(dark)
                        .on_click(move |_, window, cx| {
                            let path = path.clone();
                            row_entity
                                .update(cx, move |this, cx| this.select_bookmark(path, window, cx));
                        });
                        let drag_move = cx.listener(
                            move |this, event: &gpui::DragMoveEvent<BookmarkDrag>, _window, cx| {
                                let local_y = event.event.position.y.as_f32()
                                    - event.bounds.origin.y.as_f32();
                                let after = local_y >= event.bounds.size.height.as_f32() / 2.0;
                                let next = Some((target_path.clone(), after));
                                if this.bookmark_drag_target != next {
                                    this.bookmark_drag_target = next;
                                    cx.notify();
                                }
                            },
                        );
                        let mut container = div()
                            .id(format!(
                                "bookmark-drag-{}",
                                drag_path
                                    .iter()
                                    .map(usize::to_string)
                                    .collect::<Vec<_>>()
                                    .join("-"),
                            ))
                            .w_full()
                            .child(row)
                            .on_drag(BookmarkDrag { path: drag_path }, |_, _, _, cx| {
                                cx.new(|_| gpui::Empty)
                            })
                            .on_drag_move(drag_move);
                        if is_drop_target {
                            container = container.border_2().border_color(rgb(palette.accent));
                        }
                        container
                    }))
            };
            let close_entity = entity.clone();
            let cancel_entity = entity.clone();
            let apply_entity = entity.clone();
            let add_entity = entity.clone();
            let delete_entity = entity.clone();
            let title_focus = self.bookmark_title.read(cx).focus_handle(cx);
            let controls = div()
                .flex()
                .gap(px(8.))
                .mb(px(12.))
                .child(
                    Button::new("bookmarks-add", cx.focus_handle())
                        .label(i18n::t("bookmarks.add"))
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            add_entity.update(cx, |this, cx| this.add_bookmark(cx));
                        }),
                )
                .child(
                    Button::new("bookmarks-delete", cx.focus_handle())
                        .label(i18n::t("bookmarks.delete"))
                        .disabled(selected.is_none())
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            delete_entity.update(cx, |this, cx| this.delete_bookmark(cx));
                        }),
                );
            Dialog::new("bookmarks", i18n::t("bookmarks.title"), Width::Md, dark)
                .close(
                    "bookmarks-close",
                    self.bookmark_close_focus.clone(),
                    i18n::t("common.close"),
                )
                .tab_order(vec![title_focus, self.bookmark_apply_focus.clone()])
                .return_focus(self.focus.clone())
                .on_dismiss(move |window, cx| {
                    close_entity.update(cx, |this, cx| this.close_bookmarks_editor(window, cx));
                })
                .child(controls)
                .child(list)
                .child(
                    TextField::new(
                        "bookmarks-title",
                        i18n::t("bookmarks.titlePlaceholder"),
                        self.bookmark_title.clone(),
                    )
                    .dark(dark),
                )
                .action(
                    Button::new("bookmarks-cancel", self.bookmark_close_focus.clone())
                        .label(i18n::t("bookmarks.cancel"))
                        .dark(dark)
                        .on_click(move |_, window, cx| {
                            cancel_entity
                                .update(cx, |this, cx| this.close_bookmarks_editor(window, cx));
                        }),
                )
                .action(
                    Button::new("bookmarks-apply", self.bookmark_apply_focus.clone())
                        .label(i18n::t("bookmarks.apply"))
                        .variant(Variant::Primary)
                        .disabled(selected.is_none() || self.operation_pending)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            apply_entity.update(cx, |this, cx| this.apply_bookmark_rename(cx));
                        }),
                )
        });
        let notes_dialog = if self.notes_open {
            let selected_id = self.note_form_mode.as_ref().and_then(|mode| match mode {
                crate::notes::FormMode::Edit(id) | crate::notes::FormMode::Reply(id) => {
                    Some(id.clone())
                }
                _ => None,
            });
            let filtered_notes = self.note_filter.apply(&self.notes);
            let rows = filtered_notes.into_iter().enumerate().map(|(index, note)| {
                let row_entity = entity.clone();
                let id = note.id.clone();
                let selected = selected_id.as_deref() == Some(note.id.as_str());
                let status = note
                    .status
                    .as_deref()
                    .map(|status| format!(" · {status}"))
                    .unwrap_or_default();
                let reply_count = if note.replies.is_empty() {
                    String::new()
                } else {
                    format!(" · {} {}", note.replies.len(), i18n::t("notes.replies"))
                };
                Button::new(format!("notes-row-{index}"), cx.focus_handle())
                    .label(format!(
                        "{} · {} · {}{}{}",
                        note.page_index + 1,
                        note.subtype,
                        note.contents,
                        status,
                        reply_count
                    ))
                    .variant(if selected {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .on_click(move |_, window, cx| {
                        row_entity.update(cx, |this, cx| this.select_note(&id, window, cx));
                    })
            });
            let list = if self.notes.is_empty() {
                div()
                    .id("notes-empty")
                    .w_full()
                    .py(px(20.))
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("notes.empty"))
                    .into_any_element()
            } else {
                div()
                    .id("notes-list")
                    .w_full()
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .into_any_element()
            };
            let add_entity = entity.clone();
            let add_text_entity = entity.clone();
            let reply_entity = entity.clone();
            let complete_entity = entity.clone();
            let kind_entity = entity.clone();
            let author_entity = entity.clone();
            let export_entity = entity.clone();
            let flatten_entity = entity.clone();
            let apply_entity = entity.clone();
            let close_entity = entity.clone();
            let reply_id = selected_id.clone();
            let complete_id = selected_id;
            let cancel_entity = entity.clone();
            Some(
                Dialog::new("notes", i18n::t("notes.title"), Width::Md, dark)
                    .close(
                        "notes-close",
                        self.note_close_focus.clone(),
                        i18n::t("common.close"),
                    )
                    .tab_order(vec![
                        self.note_content.read(cx).focus_handle(cx),
                        self.note_author.read(cx).focus_handle(cx),
                        self.note_apply_focus.clone(),
                    ])
                    .return_focus(self.focus.clone())
                    .on_dismiss(move |window, cx| {
                        close_entity.update(cx, |this, cx| this.close_notes_editor(window, cx));
                    })
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .w_full()
                            .gap(px(8.))
                            .child(
                                Button::new("notes-add", cx.focus_handle())
                                    .label(i18n::t("notes.addNote"))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        add_entity.update(cx, |this, cx| {
                                            this.begin_add_note_form(
                                                crate::notes::FormMode::AddNote,
                                                cx,
                                            )
                                        });
                                    }),
                            )
                            .child(
                                Button::new("notes-add-text", cx.focus_handle())
                                    .label(i18n::t("notes.addText"))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        add_text_entity.update(cx, |this, cx| {
                                            this.begin_add_note_form(
                                                crate::notes::FormMode::AddFreeText,
                                                cx,
                                            )
                                        });
                                    }),
                            )
                            .child(
                                Button::new("notes-filter-kind", cx.focus_handle())
                                    .label(format!(
                                        "{}: {}",
                                        i18n::t("notes.filterKind"),
                                        self.note_filter
                                            .kind
                                            .clone()
                                            .unwrap_or_else(|| i18n::t("notes.filterAll"))
                                    ))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        kind_entity.update(cx, |this, cx| this.cycle_note_kind(cx));
                                    }),
                            )
                            .child(
                                Button::new("notes-filter-author", cx.focus_handle())
                                    .label(format!(
                                        "{}: {}",
                                        i18n::t("notes.filterAuthor"),
                                        self.note_filter
                                            .author
                                            .clone()
                                            .unwrap_or_else(|| i18n::t("notes.filterAll"))
                                    ))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        author_entity
                                            .update(cx, |this, cx| this.cycle_note_author(cx));
                                    }),
                            )
                            .child(
                                Button::new("notes-export-csv", cx.focus_handle())
                                    .label(i18n::t("notes.exportCsv"))
                                    .disabled(self.operation_pending)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        export_entity
                                            .update(cx, |this, cx| this.export_notes_csv(cx));
                                    }),
                            )
                            .child(
                                Button::new("notes-flatten", cx.focus_handle())
                                    .label(i18n::t("notes.flatten"))
                                    .disabled(self.operation_pending || self.notes.is_empty())
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        flatten_entity
                                            .update(cx, |this, cx| this.flatten_notes(cx));
                                    }),
                            )
                            .child(
                                Button::new("notes-reply", cx.focus_handle())
                                    .label(i18n::t("notes.reply"))
                                    .disabled(reply_id.is_none() || self.operation_pending)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        reply_entity
                                            .update(cx, |this, cx| this.begin_reply_form(cx));
                                    }),
                            )
                            .child(
                                Button::new("notes-complete", cx.focus_handle())
                                    .label(i18n::t("notes.complete"))
                                    .disabled(complete_id.is_none() || self.operation_pending)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        if let Some(id) = complete_id.as_deref() {
                                            complete_entity.update(cx, |this, cx| {
                                                this.mark_note_completed(id, cx)
                                            });
                                        }
                                    }),
                            ),
                    )
                    .child(
                        TextField::new(
                            "notes-content",
                            i18n::t("notes.contentPlaceholder"),
                            self.note_content.clone(),
                        )
                        .dark(dark),
                    )
                    .child(
                        TextField::new(
                            "notes-author",
                            i18n::t("notes.authorPlaceholder"),
                            self.note_author.clone(),
                        )
                        .dark(dark),
                    )
                    .action(
                        Button::new("notes-cancel", self.note_close_focus.clone())
                            .label(i18n::t("notes.cancel"))
                            .dark(dark)
                            .on_click(move |_, window, cx| {
                                cancel_entity
                                    .update(cx, |this, cx| this.close_notes_editor(window, cx));
                            }),
                    )
                    .action(
                        Button::new("notes-apply", self.note_apply_focus.clone())
                            .label(i18n::t("notes.save"))
                            .variant(Variant::Primary)
                            .disabled(self.operation_pending || self.note_form_mode.is_none())
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                apply_entity.update(cx, |this, cx| this.apply_note_form(cx));
                            }),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let links_dialog = if self.links_open {
            let selected_id = self.link_form_mode.as_ref().and_then(|mode| match mode {
                crate::links::LinkFormMode::Edit(id) => Some(id.clone()),
                crate::links::LinkFormMode::Add { .. } => None,
            });
            let rows = self.links.iter().enumerate().map(|(index, link)| {
                let row_entity = entity.clone();
                let id = link.id.clone();
                let selected = selected_id.as_deref() == Some(link.id.as_str());
                let kind_label = if link.kind == "page" {
                    i18n::t("links.kind.page")
                } else {
                    i18n::t("links.kind.uri")
                };
                Button::new(format!("links-row-{index}"), cx.focus_handle())
                    .label(format!(
                        "{} · {} · {}",
                        link.page_index + 1,
                        kind_label,
                        link.display_target()
                    ))
                    .variant(if selected {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .on_click(move |_, window, cx| {
                        row_entity.update(cx, |this, cx| this.select_link(&id, window, cx));
                    })
            });
            let list = if self.links.is_empty() {
                div()
                    .id("links-empty")
                    .w_full()
                    .py(px(20.))
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("links.none"))
                    .into_any_element()
            } else {
                div()
                    .id("links-list")
                    .w_full()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .into_any_element()
            };
            let add_entity = entity.clone();
            let kind_entity = entity.clone();
            let open_entity = entity.clone();
            let delete_entity = entity.clone();
            let apply_entity = entity.clone();
            let close_entity = entity.clone();
            let cancel_entity = entity.clone();
            let has_selection = selected_id.is_some();
            let status_note = self.message.clone();
            Some(
                Dialog::new("links", i18n::t("links.title"), Width::Md, dark)
                    .close(
                        "links-close",
                        self.link_close_focus.clone(),
                        i18n::t("common.close"),
                    )
                    .tab_order(vec![
                        self.link_target_input.read(cx).focus_handle(cx),
                        self.link_apply_focus.clone(),
                    ])
                    .return_focus(self.focus.clone())
                    .on_dismiss(move |window, cx| {
                        close_entity.update(cx, |this, cx| this.close_links_editor(window, cx));
                    })
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("links-add", cx.focus_handle())
                                    .label(i18n::t("links.add"))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        add_entity
                                            .update(cx, |this, cx| this.begin_add_link_form(cx));
                                    }),
                            )
                            .child(
                                Button::new("links-kind", cx.focus_handle())
                                    .label(format!(
                                        "{}: {}",
                                        i18n::t("links.form.kind"),
                                        i18n::t(match self.link_kind {
                                            crate::links::LinkTargetKind::Uri => "links.kind.uri",
                                            crate::links::LinkTargetKind::Page => "links.kind.page",
                                        })
                                    ))
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        kind_entity
                                            .update(cx, |this, cx| this.toggle_link_kind(cx));
                                    }),
                            )
                            .child(
                                Button::new("links-open", cx.focus_handle())
                                    .label(i18n::t("links.open"))
                                    .disabled(!has_selection || self.operation_pending)
                                    .dark(dark)
                                    .on_click(move |_, window, cx| {
                                        open_entity.update(cx, |this, cx| {
                                            this.activate_selected_link(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("links-delete", cx.focus_handle())
                                    .label(i18n::t("links.delete"))
                                    .disabled(!has_selection || self.operation_pending)
                                    .dark(dark)
                                    .on_click(move |_, _, cx| {
                                        delete_entity
                                            .update(cx, |this, cx| this.remove_selected_link(cx));
                                    }),
                            ),
                    )
                    .child(
                        TextField::new(
                            "links-target",
                            i18n::t(match self.link_kind {
                                crate::links::LinkTargetKind::Uri => "links.form.uri",
                                crate::links::LinkTargetKind::Page => "links.kind.page",
                            }),
                            self.link_target_input.clone(),
                        )
                        .dark(dark),
                    )
                    .when_some(status_note, |dialog, text| {
                        dialog.child(
                            div()
                                .id("links-error")
                                .text_color(rgb(palette.accent))
                                .child(text),
                        )
                    })
                    .action(
                        Button::new("links-cancel", self.link_close_focus.clone())
                            .label(i18n::t("common.close"))
                            .dark(dark)
                            .on_click(move |_, window, cx| {
                                cancel_entity
                                    .update(cx, |this, cx| this.close_links_editor(window, cx));
                            }),
                    )
                    .action(
                        Button::new("links-apply", self.link_apply_focus.clone())
                            .label(i18n::t("links.save"))
                            .variant(Variant::Primary)
                            .disabled(self.operation_pending || self.link_form_mode.is_none())
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                apply_entity.update(cx, |this, cx| this.apply_link_form(cx));
                            }),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let layers_dialog = if self.layers_open {
            let selected_layer = self
                .layer_selected
                .as_deref()
                .and_then(|id| self.layers.iter().find(|layer| layer.id == id))
                .cloned();
            let selected_locked = selected_layer.as_ref().is_some_and(|layer| layer.locked);
            let selected_visible = selected_layer.as_ref().is_none_or(|layer| layer.visible);
            let rows = self.layers.iter().enumerate().map(|(index, layer)| {
                let select_entity = entity.clone();
                let toggle_entity = entity.clone();
                let row_id = layer.id.clone();
                let toggle_id = layer.id.clone();
                let next_visible = !layer.visible;
                let selected = self.layer_selected.as_deref() == Some(layer.id.as_str());
                let name = if layer.name.is_empty() {
                    i18n::t("layers.unnamed")
                } else {
                    layer.name.clone()
                };
                let hidden_tag = if layer.visible {
                    String::new()
                } else {
                    format!(" · {}", i18n::t("layers.hiddenBadge"))
                };
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(
                        Button::new(format!("layers-row-{index}"), cx.focus_handle())
                            .label(format!(
                                "{name} ({} · {}p){hidden_tag}",
                                layer.object_count, layer.page_count
                            ))
                            .size(ButtonSize::Sm)
                            .variant(if selected {
                                Variant::Secondary
                            } else {
                                Variant::Ghost
                            })
                            .dark(dark)
                            .on_click(move |_, window, cx| {
                                select_entity
                                    .update(cx, |this, cx| this.select_layer(&row_id, window, cx));
                            }),
                    )
                    .child(
                        Button::new(format!("layers-toggle-{index}"), cx.focus_handle())
                            .label(i18n::t(if layer.visible {
                                "layers.hide"
                            } else {
                                "layers.show"
                            }))
                            .size(ButtonSize::Sm)
                            .variant(Variant::Ghost)
                            .dark(dark)
                            .disabled(self.operation_pending || layer.locked)
                            .on_click(move |_, _, cx| {
                                toggle_entity.update(cx, |this, cx| {
                                    this.toggle_layer_visibility(&toggle_id, next_visible, cx)
                                });
                            }),
                    )
            });
            let list = if self.layers.is_empty() {
                div()
                    .id("layers-empty")
                    .w_full()
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette.text))
                            .child(i18n::t("layers.none")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette.text_2))
                            .child(i18n::t("layers.noneText")),
                    )
                    .into_any_element()
            } else {
                div()
                    .id("layers-list")
                    .w_full()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .into_any_element()
            };
            let filter_buttons = crate::layers::FILTER_KINDS.iter().map(|&kind| {
                let filter_entity = entity.clone();
                let active = self.type_filter_kinds.iter().any(|k| k == kind);
                Button::new(format!("layers-filter-{kind}"), cx.focus_handle())
                    .label(i18n::t(&format!("layers.filter.{kind}")))
                    .size(ButtonSize::Sm)
                    .variant(if active {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .disabled(self.operation_pending)
                    .on_click(move |_, _, cx| {
                        filter_entity.update(cx, |this, cx| this.toggle_type_filter(kind, cx));
                    })
            });
            let close_entity = entity.clone();
            let rename_entity = entity.clone();
            let toggle_sel_entity = entity.clone();
            let remove_keep_entity = entity.clone();
            let remove_drop_entity = entity.clone();
            let flatten_entity = entity.clone();
            let status_note = self.message.clone();
            Some(
                div()
                    .id("layers-panel")
                    .absolute()
                    .right(px(16.))
                    .top(px(TOOLBAR_H + 12.))
                    .w(px(380.))
                    .max_h(px(640.))
                    .bg(rgb(palette.surface))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .rounded(px(8.))
                    .shadow(shadow_lg(dark))
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette.text))
                                    .child(i18n::t("layers.title")),
                            )
                            .child(
                                Button::new("layers-close", self.layers_close_focus.clone())
                                    .label(i18n::t("common.close"))
                                    .size(ButtonSize::Sm)
                                    .variant(Variant::Ghost)
                                    .dark(dark)
                                    .on_click(move |_, window, cx| {
                                        close_entity.update(cx, |this, cx| {
                                            this.close_layers_panel(window, cx)
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.text_2))
                                    .child(i18n::t("layers.filter.label")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(4.))
                                    .children(filter_buttons),
                            ),
                    )
                    .child(list)
                    .child(
                        TextField::new(
                            "layers-name",
                            i18n::t("layers.renamePlaceholder"),
                            self.layer_name_input.clone(),
                        )
                        .dark(dark),
                    )
                    .when_some(status_note, |panel, text| {
                        panel.child(
                            div()
                                .id("layers-error")
                                .text_xs()
                                .text_color(rgb(palette.accent))
                                .child(text),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .child(
                                Button::new("layers-rename", cx.focus_handle())
                                    .label(i18n::t("layers.rename"))
                                    .size(ButtonSize::Sm)
                                    .dark(dark)
                                    .disabled(selected_layer.is_none() || self.operation_pending)
                                    .on_click(move |_, _, cx| {
                                        rename_entity
                                            .update(cx, |this, cx| this.rename_selected_layer(cx));
                                    }),
                            )
                            .child(
                                Button::new("layers-toggle", cx.focus_handle())
                                    .label(i18n::t(if selected_visible {
                                        "layers.hide"
                                    } else {
                                        "layers.show"
                                    }))
                                    .size(ButtonSize::Sm)
                                    .dark(dark)
                                    .disabled(
                                        selected_layer.is_none()
                                            || selected_locked
                                            || self.operation_pending,
                                    )
                                    .on_click(move |_, _, cx| {
                                        if let Some(layer) = selected_layer.as_ref() {
                                            toggle_sel_entity.update(cx, |this, cx| {
                                                this.toggle_layer_visibility(
                                                    &layer.id,
                                                    !layer.visible,
                                                    cx,
                                                )
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("layers-remove-keep", cx.focus_handle())
                                    .label(i18n::t("layers.removeKeep"))
                                    .size(ButtonSize::Sm)
                                    .dark(dark)
                                    .disabled(
                                        self.layer_selected.is_none() || self.operation_pending,
                                    )
                                    .on_click(move |_, _, cx| {
                                        remove_keep_entity.update(cx, |this, cx| {
                                            this.remove_selected_layer(false, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("layers-remove-drop", cx.focus_handle())
                                    .label(i18n::t("layers.removeDrop"))
                                    .size(ButtonSize::Sm)
                                    .dark(dark)
                                    .disabled(
                                        self.layer_selected.is_none() || self.operation_pending,
                                    )
                                    .on_click(move |_, _, cx| {
                                        remove_drop_entity.update(cx, |this, cx| {
                                            this.remove_selected_layer(true, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("layers-flatten", cx.focus_handle())
                                    .label(i18n::t("layers.flatten"))
                                    .size(ButtonSize::Sm)
                                    .dark(dark)
                                    .disabled(self.layers.is_empty() || self.operation_pending)
                                    .on_click(move |_, _, cx| {
                                        flatten_entity
                                            .update(cx, |this, cx| this.flatten_all_layers(cx));
                                    }),
                            ),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let image_adjust_dialog = if self.image_adjust_open {
            let adj = self.image_adjust_state.clone();
            let b_down = entity.clone();
            let b_up = entity.clone();
            let c_down = entity.clone();
            let c_up = entity.clone();
            let rot_entity = entity.clone();
            let flip_entity = entity.clone();
            let gray_entity = entity.clone();
            let inv_entity = entity.clone();
            let close_entity = entity.clone();
            let cancel_entity = entity.clone();
            let apply_entity = entity.clone();
            let status_note = self.message.clone();
            Some(
                Dialog::new(
                    "image-adjust",
                    i18n::t("objects.image.adjust"),
                    Width::Md,
                    dark,
                )
                .close(
                    "image-adjust-close",
                    self.image_adjust_close_focus.clone(),
                    i18n::t("common.close"),
                )
                .tab_order(vec![
                    self.image_crop_input.read(cx).focus_handle(cx),
                    self.image_adjust_apply_focus.clone(),
                ])
                .return_focus(self.focus.clone())
                .on_dismiss(move |window, cx| {
                    close_entity.update(cx, |this, cx| this.close_image_adjust(window, cx));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("image-brightness-down", cx.focus_handle())
                                .label("-25")
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    b_down.update(cx, |this, cx| {
                                        this.image_adjust_state.brightness =
                                            (this.image_adjust_state.brightness - 25)
                                                .clamp(-100, 100);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("image-brightness-up", cx.focus_handle())
                                .label("+25")
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    b_up.update(cx, |this, cx| {
                                        this.image_adjust_state.brightness =
                                            (this.image_adjust_state.brightness + 25)
                                                .clamp(-100, 100);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(div().text_color(rgb(palette.text)).child(format!(
                            "{}: {}",
                            i18n::t("objects.image.brightness"),
                            adj.brightness
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("image-contrast-down", cx.focus_handle())
                                .label("-25")
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    c_down.update(cx, |this, cx| {
                                        this.image_adjust_state.contrast =
                                            (this.image_adjust_state.contrast - 25)
                                                .clamp(-100, 100);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("image-contrast-up", cx.focus_handle())
                                .label("+25")
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    c_up.update(cx, |this, cx| {
                                        this.image_adjust_state.contrast =
                                            (this.image_adjust_state.contrast + 25)
                                                .clamp(-100, 100);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(div().text_color(rgb(palette.text)).child(format!(
                            "{}: {}",
                            i18n::t("objects.image.contrast"),
                            adj.contrast
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            Button::new("image-rotate", cx.focus_handle())
                                .label(format!(
                                    "{}: {}°",
                                    i18n::t("objects.image.rotate"),
                                    adj.rotate
                                ))
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    rot_entity.update(cx, |this, cx| {
                                        this.image_adjust_state.rotate =
                                            (this.image_adjust_state.rotate + 90) % 360;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("image-flip", cx.focus_handle())
                                .label(format!("{}: {}", i18n::t("objects.image.flip"), adj.flip))
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    flip_entity.update(cx, |this, cx| {
                                        this.image_adjust_state.flip =
                                            match this.image_adjust_state.flip {
                                                "none" => "h",
                                                "h" => "v",
                                                _ => "none",
                                            };
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("image-grayscale", cx.focus_handle())
                                .label(i18n::t("objects.image.grayscale"))
                                .variant(if adj.grayscale {
                                    Variant::Secondary
                                } else {
                                    Variant::Ghost
                                })
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    gray_entity.update(cx, |this, cx| {
                                        this.image_adjust_state.grayscale =
                                            !this.image_adjust_state.grayscale;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("image-invert", cx.focus_handle())
                                .label(i18n::t("objects.image.invert"))
                                .variant(if adj.invert {
                                    Variant::Secondary
                                } else {
                                    Variant::Ghost
                                })
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    inv_entity.update(cx, |this, cx| {
                                        this.image_adjust_state.invert =
                                            !this.image_adjust_state.invert;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .child(
                    TextField::new(
                        "image-crop",
                        i18n::t("objects.image.crop"),
                        self.image_crop_input.clone(),
                    )
                    .dark(dark),
                )
                .when_some(status_note, |dialog, text| {
                    dialog.child(
                        div()
                            .id("image-adjust-error")
                            .text_color(rgb(palette.accent))
                            .child(text),
                    )
                })
                .action(
                    Button::new("image-adjust-cancel", self.image_adjust_close_focus.clone())
                        .label(i18n::t("common.close"))
                        .dark(dark)
                        .on_click(move |_, window, cx| {
                            cancel_entity
                                .update(cx, |this, cx| this.close_image_adjust(window, cx));
                        }),
                )
                .action(
                    Button::new("image-adjust-apply", self.image_adjust_apply_focus.clone())
                        .label(i18n::t("objects.image.apply"))
                        .variant(Variant::Primary)
                        .disabled(self.operation_pending)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            apply_entity.update(cx, |this, cx| this.apply_image_adjust(cx));
                        }),
                )
                .into_any_element(),
            )
        } else {
            None
        };
        let mut forms_focused_field: Option<String> = None;
        let forms_dialog = if self.forms_open {
            if self.forms_flatten_confirm {
                if self.forms_focus_pending {
                    self.forms_focus_pending = false;
                    self.forms_focus_field = None;
                    let target = self.forms_flatten_cancel_focus.clone();
                    window.defer(cx, move |window, cx| {
                        window.focus(&target, cx);
                        window.refresh();
                    });
                }
                let dismiss_entity = entity.clone();
                let cancel_entity = entity.clone();
                let confirm_entity = entity.clone();
                let status_note = self.message.clone();
                Some(
                    Dialog::new(
                        "forms-flatten-confirm",
                        i18n::t("forms.flattenConfirmTitle"),
                        Width::Md,
                        dark,
                    )
                    .close(
                        "forms-flatten-close",
                        self.forms_close_focus.clone(),
                        i18n::t("common.close"),
                    )
                    .tab_order(vec![
                        self.forms_flatten_cancel_focus.clone(),
                        self.forms_flatten_confirm_focus.clone(),
                    ])
                    .return_focus(self.focus.clone())
                    .on_dismiss(move |_, cx| {
                        dismiss_entity.update(cx, |this, cx| this.cancel_forms_flatten_confirm(cx));
                    })
                    .child(
                        div()
                            .id("forms-flatten-message")
                            .text_size(px(chef_theme::shared::TEXT_SM))
                            .text_color(rgb(palette.text))
                            .child(i18n::t("forms.flattenConfirmMessage")),
                    )
                    .when_some(status_note, |dialog, text| {
                        dialog.child(
                            div()
                                .id("forms-error")
                                .text_xs()
                                .text_color(rgb(palette.accent))
                                .child(text),
                        )
                    })
                    .action(
                        Button::new(
                            "forms-flatten-cancel",
                            self.forms_flatten_cancel_focus.clone(),
                        )
                        .label(i18n::t("common.cancel"))
                        .disabled(self.operation_pending)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            cancel_entity
                                .update(cx, |this, cx| this.cancel_forms_flatten_confirm(cx));
                        }),
                    )
                    .action(
                        Button::new(
                            "forms-flatten-confirm-action",
                            self.forms_flatten_confirm_focus.clone(),
                        )
                        .label(i18n::t("forms.flattenConfirmAction"))
                        .variant(Variant::Danger)
                        .disabled(self.operation_pending || self.document_signed)
                        .dark(dark)
                        .on_click(move |_, _, cx| {
                            confirm_entity.update(cx, |this, cx| this.confirm_forms_flatten(cx));
                        }),
                    )
                    .into_any_element(),
                )
            } else if let Some(pending) = self.forms_create_pending {
                let draft_snapshot = self.forms_create_draft.clone();
                let existing_names = self.existing_form_field_names();
                let create_issue = crate::forms_create::validate_create(
                    &draft_snapshot,
                    Some(&pending),
                    &existing_names,
                );
                let submit_disabled =
                    self.operation_pending || self.document_signed || create_issue.is_some();

                let kind_labels: Vec<gpui::SharedString> =
                    crate::forms_create::CreateFieldKind::ALL
                        .iter()
                        .map(|kind| gpui::SharedString::from(i18n::t(kind.i18n_key())))
                        .collect();
                let kind_focus = trigger_focus("form-create-kind".to_string(), window, cx);
                let name_focus = self.forms_create_name_input.read(cx).focus_handle(cx);
                let label_focus = self.forms_create_label_input.read(cx).focus_handle(cx);
                let mut create_tab_order = vec![kind_focus, name_focus.clone(), label_focus];
                if draft_snapshot.kind.needs_options() {
                    create_tab_order
                        .push(self.forms_create_options_input.read(cx).focus_handle(cx));
                }
                if draft_snapshot.kind.needs_max_len() {
                    create_tab_order.push(self.forms_create_maxlen_input.read(cx).focus_handle(cx));
                }
                create_tab_order.push(self.forms_create_required_focus.clone());
                create_tab_order.push(self.forms_create_cancel_focus.clone());
                if !submit_disabled {
                    create_tab_order.push(self.forms_create_submit_focus.clone());
                }

                if self.forms_focus_pending {
                    self.forms_focus_pending = false;
                    self.forms_focus_field = None;
                    let target = name_focus;
                    window.defer(cx, move |window, cx| {
                        window.focus(&target, cx);
                        window.refresh();
                    });
                }

                let name_error = match create_issue {
                    Some(crate::forms_create::CreateIssue::Duplicate) => {
                        Some(i18n::t("forms.issues.duplicate"))
                    }
                    Some(crate::forms_create::CreateIssue::Name)
                        if !draft_snapshot.name.is_empty() =>
                    {
                        Some(i18n::t("forms.issues.name"))
                    }
                    _ => None,
                };
                let options_error = match create_issue {
                    Some(crate::forms_create::CreateIssue::RadioSize) => {
                        Some(i18n::t("forms.issues.radioSize"))
                    }
                    Some(crate::forms_create::CreateIssue::Options)
                        if !draft_snapshot.options_text.is_empty() =>
                    {
                        Some(i18n::t("forms.issues.options"))
                    }
                    _ => None,
                };
                let max_len_error =
                    matches!(create_issue, Some(crate::forms_create::CreateIssue::MaxLen))
                        && !draft_snapshot.max_len_text.is_empty();

                let placement_text = i18n::t_with(
                    "forms.placement",
                    &[
                        ("page", &(pending.page_index + 1).to_string()),
                        ("rect", &pending.placement_rect_text()),
                    ],
                );
                let kind_entity = entity.clone();
                let req_entity = entity.clone();
                let close_entity = entity.clone();
                let cancel_entity = entity.clone();
                let submit_entity = entity.clone();
                let status_note = self.message.clone();
                let signed_note = self
                    .document_signed
                    .then(|| i18n::t("errors.BLOCKED_BY_SIGNATURE"));

                Some(
                    Dialog::new("forms", i18n::t("forms.title"), Width::Xl, dark)
                        .close(
                            "forms-close",
                            self.forms_close_focus.clone(),
                            i18n::t("common.close"),
                        )
                        .tab_order(create_tab_order)
                        .return_focus(self.focus.clone())
                        .on_dismiss(move |window, cx| {
                            close_entity
                                .update(cx, |this, cx| this.close_forms_dialog(window, cx));
                        })
                        .when_some(signed_note, |dialog, text| {
                            dialog.child(
                                div()
                                    .id("forms-signed-warning")
                                    .text_xs()
                                    .text_color(rgb(palette.accent))
                                    .child(text),
                            )
                        })
                        .child(
                            div()
                                .w_full()
                                .min_h(px(340.))
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .id("form-create-placement")
                                        .text_xs()
                                        .text_color(rgb(palette.text_2))
                                        .child(placement_text),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .items_start()
                                        .gap(px(16.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.))
                                                .child(
                                                    div()
                                                        .text_size(px(chef_theme::shared::TEXT_SM))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(rgb(palette.text_2))
                                                        .child(i18n::t("forms.kindLabel")),
                                                )
                                                .child(
                                                    Select::new(
                                                        "form-create-kind",
                                                        i18n::t("forms.kindLabel"),
                                                        kind_labels,
                                                    )
                                                    .selected(draft_snapshot.kind.index())
                                                    .width(240.0)
                                                    .dark(dark)
                                                    .on_change(move |idx, _, cx| {
                                                        if let Some(kind) = crate::forms_create::CreateFieldKind::from_index(idx) {
                                                            kind_entity.update(cx, |this, cx| {
                                                                this.forms_create_draft.kind = kind;
                                                                this.message = None;
                                                                cx.notify();
                                                            });
                                                        }
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.))
                                                .child(
                                                    TextField::new(
                                                        "form-create-name",
                                                        i18n::t("forms.name"),
                                                        self.forms_create_name_input.clone(),
                                                    )
                                                    .dark(dark),
                                                )
                                                .when_some(name_error, |col, err| {
                                                    col.child(
                                                        div()
                                                            .id("form-create-name-error")
                                                            .text_xs()
                                                            .text_color(rgb(palette.accent))
                                                            .child(err),
                                                    )
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .items_start()
                                        .gap(px(16.))
                                        .child(
                                            TextField::new(
                                                "form-create-label",
                                                i18n::t("forms.tooltip"),
                                                self.forms_create_label_input.clone(),
                                            )
                                            .dark(dark),
                                        )
                                        .when(draft_snapshot.kind.needs_options(), |row| {
                                            row.child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(4.))
                                                    .child(
                                                        TextField::new(
                                                            "form-create-options",
                                                            i18n::t("forms.options"),
                                                            self.forms_create_options_input.clone(),
                                                        )
                                                        .dark(dark),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(palette.text_2))
                                                            .child(i18n::t("forms.optionsHint")),
                                                    )
                                                    .when_some(options_error, |col, err| {
                                                        col.child(
                                                            div()
                                                                .id("form-create-options-error")
                                                                .text_xs()
                                                                .text_color(rgb(palette.accent))
                                                                .child(err),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when(draft_snapshot.kind.needs_max_len(), |row| {
                                            row.child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(4.))
                                                    .child(
                                                        TextField::new(
                                                            "form-create-maxlen",
                                                            i18n::t("forms.maxLength"),
                                                            self.forms_create_maxlen_input.clone(),
                                                        )
                                                        .dark(dark),
                                                    )
                                                    .when(max_len_error, |col| {
                                                        col.child(
                                                            div()
                                                                .id("form-create-maxlen-error")
                                                                .text_xs()
                                                                .text_color(rgb(palette.accent))
                                                                .child(i18n::t("forms.issues.maxLen")),
                                                        )
                                                    }),
                                            )
                                        }),
                                )
                                .child(
                                    Checkbox::new(
                                        "form-create-required",
                                        self.forms_create_required_focus.clone(),
                                        i18n::t("forms.requiredFlag"),
                                        if draft_snapshot.required {
                                            CheckState::Checked
                                        } else {
                                            CheckState::Unchecked
                                        },
                                    )
                                    .dark(dark)
                                    .on_change(move |next_state, _, cx| {
                                        req_entity.update(cx, |this, cx| {
                                            this.forms_create_draft.required =
                                                *next_state == CheckState::Checked;
                                            cx.notify();
                                        });
                                    }),
                                ),
                        )
                        .when_some(status_note, |dialog, text| {
                            dialog.child(
                                div()
                                    .id("forms-error")
                                    .text_xs()
                                    .text_color(rgb(palette.accent))
                                    .child(text),
                            )
                        })
                        .action(
                            Button::new(
                                "forms-create-cancel",
                                self.forms_create_cancel_focus.clone(),
                            )
                            .label(i18n::t("common.cancel"))
                            .disabled(self.operation_pending)
                            .dark(dark)
                            .on_click(move |_, window, cx| {
                                cancel_entity
                                    .update(cx, |this, cx| this.close_forms_dialog(window, cx));
                            }),
                        )
                        .action(
                            Button::new(
                                "forms-create-submit",
                                self.forms_create_submit_focus.clone(),
                            )
                            .label(i18n::t("forms.create"))
                            .variant(Variant::Primary)
                            .disabled(submit_disabled)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                submit_entity
                                    .update(cx, |this, cx| this.submit_forms_create(cx));
                            }),
                        )
                        .into_any_element(),
                )
            } else {
                let draft_snapshot = self.forms_draft.clone();
                let mut forms_tab_order = Vec::new();
                let mut first_editable_focus: Option<FocusHandle> = None;
                let mut requested_focus: Option<FocusHandle> = None;
                let target_field_name = self.forms_focus_field.clone();
                let mut list_rows = Vec::new();
                let mut header_note = i18n::t("forms.empty");
                let mut has_xfa = false;
                let mut changed_count = 0usize;

                if let Some(draft) = draft_snapshot.as_ref() {
                    has_xfa = draft.doc.xfa;
                    changed_count = draft.changed_count();
                    header_note = if draft.doc.fields.is_empty() {
                        i18n::t("forms.empty")
                    } else {
                        i18n::tn("forms.count", draft.doc.fields.len() as i64, &[])
                    };
                    for field in &draft.doc.fields {
                        let control_id = draft
                            .control_ids
                            .get(&field.name)
                            .cloned()
                            .unwrap_or_else(|| format!("form-field-{}", field.name));
                        let current_val = draft
                            .value_of(&field.name)
                            .cloned()
                            .unwrap_or_else(|| field.value.clone());
                        let mut meta_parts = Vec::new();
                        if let Some(page_idx) = field.page {
                            meta_parts.push(i18n::t_with(
                                "notes.page",
                                &[("page", &(page_idx + 1).to_string())],
                            ));
                        }
                        meta_parts.push(i18n::t(field.kind.i18n_key()));
                        if field.required {
                            meta_parts.push(i18n::t("forms.required"));
                        }
                        if let Some(max_len) = field.max_len {
                            meta_parts.push(i18n::t_with(
                                "forms.maxLen",
                                &[("count", &max_len.to_string())],
                            ));
                        }

                        let mut title_block = div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(chef_theme::shared::TEXT_SM))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.text))
                                    .child(field.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.text_2))
                                    .child(meta_parts.join(" · ")),
                            );
                        if let Some(tip) = field
                            .tooltip
                            .as_deref()
                            .map(str::trim)
                            .filter(|t| !t.is_empty() && *t != field.name)
                        {
                            title_block = div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(title_block)
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette.text_2))
                                        .child(tip.to_string()),
                                );
                        }

                        let control_el = if !field.can_edit() {
                            let summary = match field.kind {
                                crate::forms_fill::FormFieldKind::Signature => {
                                    i18n::t("forms.signatureHint")
                                }
                                crate::forms_fill::FormFieldKind::Button => {
                                    i18n::t("forms.buttonField")
                                }
                                _ => {
                                    let text = match &current_val {
                                        crate::forms_fill::FieldValue::Bool(true) => {
                                            "Yes".to_string()
                                        }
                                        crate::forms_fill::FieldValue::Bool(false) => {
                                            "Off".to_string()
                                        }
                                        crate::forms_fill::FieldValue::Text(s) => s.clone(),
                                        crate::forms_fill::FieldValue::List(items) => {
                                            items.join(", ")
                                        }
                                    };
                                    if text.is_empty() {
                                        "—".to_string()
                                    } else {
                                        text
                                    }
                                }
                            };
                            div()
                                .text_size(px(chef_theme::shared::TEXT_SM))
                                .text_color(rgb(palette.text_2))
                                .child(summary)
                                .into_any_element()
                        } else {
                            match field.kind {
                                crate::forms_fill::FormFieldKind::Text
                                | crate::forms_fill::FormFieldKind::Multiline
                                | crate::forms_fill::FormFieldKind::Comb
                                | crate::forms_fill::FormFieldKind::Password => {
                                    if let Some(FormControlState::Text { input, .. }) =
                                        self.forms_controls.get(&field.name)
                                    {
                                        let input_focus = input.read(cx).focus_handle(cx);
                                        let focused = input_focus.is_focused(window);
                                        if focused {
                                            forms_focused_field = Some(field.name.clone());
                                        }
                                        if first_editable_focus.is_none() {
                                            first_editable_focus = Some(input_focus.clone());
                                        }
                                        if target_field_name.as_deref() == Some(field.name.as_str())
                                        {
                                            requested_focus = Some(input_focus.clone());
                                        }
                                        forms_tab_order.push(input_focus);
                                        let current_text = input.read(cx).text().to_string();
                                        a11y::register(Registered {
                                            id: control_id.clone(),
                                            role: "textbox",
                                            name: field.name.clone(),
                                            disabled: false,
                                            focused,
                                            hovered: false,
                                            checked: None,
                                            value: Some(current_text),
                                            bounds: None,
                                        });
                                        let bounds_key = control_id.clone();
                                        div()
                                            .w_full()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .w_full()
                                                    .h(px(30.))
                                                    .px(px(6.))
                                                    .rounded(px(6.))
                                                    .border_1()
                                                    .border_color(rgb(if focused {
                                                        palette.accent
                                                    } else {
                                                        palette.border
                                                    }))
                                                    .bg(rgb(palette.surface))
                                                    .child(input.clone()),
                                            )
                                            .on_children_prepainted(move |bounds, _, _| {
                                                if let Some(b) = bounds.first() {
                                                    a11y::set_bounds(&bounds_key, *b);
                                                }
                                            })
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                crate::forms_fill::FormFieldKind::Checkbox => {
                                    if let Some(FormControlState::Checkbox { focus }) =
                                        self.forms_controls.get(&field.name)
                                    {
                                        if focus.is_focused(window) {
                                            forms_focused_field = Some(field.name.clone());
                                        }
                                        if first_editable_focus.is_none() {
                                            first_editable_focus = Some(focus.clone());
                                        }
                                        if target_field_name.as_deref() == Some(field.name.as_str())
                                        {
                                            requested_focus = Some(focus.clone());
                                        }
                                        forms_tab_order.push(focus.clone());
                                        let cb_entity = entity.clone();
                                        let cb_field = field.name.clone();
                                        let state = if current_val.as_bool() {
                                            CheckState::Checked
                                        } else {
                                            CheckState::Unchecked
                                        };
                                        Checkbox::new(
                                            control_id,
                                            focus.clone(),
                                            field.display_label(),
                                            state,
                                        )
                                        .dark(dark)
                                        .on_change(move |next_state, _, cx| {
                                            cb_entity.update(cx, |this, cx| {
                                                if let Some(draft) = this.forms_draft.as_mut() {
                                                    draft.set_bool(
                                                        &cb_field,
                                                        *next_state == CheckState::Checked,
                                                    );
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                crate::forms_fill::FormFieldKind::Radio => {
                                    if let Some(FormControlState::Radio { item_focuses }) =
                                        self.forms_controls.get(&field.name)
                                        && !field.options.is_empty()
                                    {
                                        if item_focuses.iter().any(|f| f.is_focused(window)) {
                                            forms_focused_field = Some(field.name.clone());
                                        }
                                        let selected = crate::forms_fill::radio_selected_index(
                                            field,
                                            Some(&current_val),
                                        );
                                        let enabled = vec![true; item_focuses.len()];
                                        if let Some(stop_idx) = tab_stop_index(&enabled, selected)
                                            && let Some(stop_focus) = item_focuses.get(stop_idx)
                                        {
                                            if first_editable_focus.is_none() {
                                                first_editable_focus = Some(stop_focus.clone());
                                            }
                                            if target_field_name.as_deref()
                                                == Some(field.name.as_str())
                                            {
                                                requested_focus = Some(stop_focus.clone());
                                            }
                                            forms_tab_order.push(stop_focus.clone());
                                        }
                                        let items: Vec<RadioItem> = field
                                            .options
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(idx, opt)| {
                                                item_focuses.get(idx).map(|f| {
                                                    RadioItem::new(
                                                        format!("{control_id}-opt-{idx}"),
                                                        f.clone(),
                                                        opt.label().to_string(),
                                                    )
                                                })
                                            })
                                            .collect();
                                        let radio_entity = entity.clone();
                                        let radio_field = field.name.clone();
                                        let radio_options = field.options.clone();
                                        RadioGroup::new(control_id, field.name.clone(), items)
                                            .selected(selected)
                                            .dark(dark)
                                            .on_change(move |idx, _, cx| {
                                                if let Some(opt) = radio_options.get(idx) {
                                                    let export = opt.export.clone();
                                                    radio_entity.update(cx, |this, cx| {
                                                        if let Some(draft) =
                                                            this.forms_draft.as_mut()
                                                        {
                                                            draft.set_choice(&radio_field, export);
                                                        }
                                                        cx.notify();
                                                    });
                                                }
                                            })
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                crate::forms_fill::FormFieldKind::Dropdown => {
                                    if let Some(FormControlState::Dropdown {
                                        control_id: select_id,
                                    }) = self.forms_controls.get(&field.name)
                                    {
                                        let trigger = trigger_focus(select_id.clone(), window, cx);
                                        if trigger.is_focused(window) {
                                            forms_focused_field = Some(field.name.clone());
                                        }
                                        if first_editable_focus.is_none() {
                                            first_editable_focus = Some(trigger.clone());
                                        }
                                        if target_field_name.as_deref() == Some(field.name.as_str())
                                        {
                                            requested_focus = Some(trigger.clone());
                                        }
                                        forms_tab_order.push(trigger);
                                        let mut labels =
                                            vec![gpui::SharedString::from(i18n::t("forms.choose"))];
                                        labels.extend(field.options.iter().map(|opt| {
                                            gpui::SharedString::from(opt.label().to_string())
                                        }));
                                        let selected = crate::forms_fill::dropdown_selected_index(
                                            field,
                                            Some(&current_val),
                                        );
                                        let sel_entity = entity.clone();
                                        let sel_field_def = field.clone();
                                        Select::new(select_id.clone(), field.name.clone(), labels)
                                            .selected(selected)
                                            .width(240.0)
                                            .dark(dark)
                                            .on_change(move |idx, _, cx| {
                                                let next_val =
                                                    crate::forms_fill::dropdown_value_for_index(
                                                        &sel_field_def,
                                                        idx,
                                                    );
                                                let name = sel_field_def.name.clone();
                                                sel_entity.update(cx, |this, cx| {
                                                    if let Some(draft) = this.forms_draft.as_mut() {
                                                        draft.set_choice(&name, next_val);
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                crate::forms_fill::FormFieldKind::Listbox => {
                                    if let Some(FormControlState::Listbox { item_focuses }) =
                                        self.forms_controls.get(&field.name)
                                        && !field.options.is_empty()
                                    {
                                        if item_focuses.iter().any(|f| f.is_focused(window)) {
                                            forms_focused_field = Some(field.name.clone());
                                        }
                                        if field.multi_select {
                                            if let Some(first) = item_focuses.first() {
                                                if first_editable_focus.is_none() {
                                                    first_editable_focus = Some(first.clone());
                                                }
                                                if target_field_name.as_deref()
                                                    == Some(field.name.as_str())
                                                {
                                                    requested_focus = Some(first.clone());
                                                }
                                            }
                                            forms_tab_order.extend(item_focuses.iter().cloned());
                                            let selected_set = current_val.selected_list();
                                            let items: Vec<_> = field
                                                .options
                                                .iter()
                                                .enumerate()
                                                .filter_map(|(idx, opt)| {
                                                    item_focuses.get(idx).map(|f| {
                                                        let is_checked = selected_set
                                                            .iter()
                                                            .any(|s| s == &opt.export);
                                                        let state = if is_checked {
                                                            CheckState::Checked
                                                        } else {
                                                            CheckState::Unchecked
                                                        };
                                                        let lb_entity = entity.clone();
                                                        let lb_field = field.name.clone();
                                                        let lb_export = opt.export.clone();
                                                        Checkbox::new(
                                                            format!("{control_id}-opt-{idx}"),
                                                            f.clone(),
                                                            opt.label().to_string(),
                                                            state,
                                                        )
                                                        .dark(dark)
                                                        .on_change(move |_, _, cx| {
                                                            let export = lb_export.clone();
                                                            let name = lb_field.clone();
                                                            lb_entity.update(cx, |this, cx| {
                                                                if let Some(draft) =
                                                                    this.forms_draft.as_mut()
                                                                {
                                                                    draft.toggle_list_option(
                                                                        &name, export,
                                                                    );
                                                                }
                                                                cx.notify();
                                                            });
                                                        })
                                                        .into_any_element()
                                                    })
                                                })
                                                .collect();
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.))
                                                .children(items)
                                                .into_any_element()
                                        } else {
                                            let selected = crate::forms_fill::radio_selected_index(
                                                field,
                                                Some(&current_val),
                                            );
                                            let enabled = vec![true; item_focuses.len()];
                                            if let Some(stop_idx) =
                                                tab_stop_index(&enabled, selected)
                                                && let Some(stop_focus) = item_focuses.get(stop_idx)
                                            {
                                                if first_editable_focus.is_none() {
                                                    first_editable_focus = Some(stop_focus.clone());
                                                }
                                                if target_field_name.as_deref()
                                                    == Some(field.name.as_str())
                                                {
                                                    requested_focus = Some(stop_focus.clone());
                                                }
                                                forms_tab_order.push(stop_focus.clone());
                                            }
                                            let items: Vec<RadioItem> = field
                                                .options
                                                .iter()
                                                .enumerate()
                                                .filter_map(|(idx, opt)| {
                                                    item_focuses.get(idx).map(|f| {
                                                        RadioItem::new(
                                                            format!("{control_id}-opt-{idx}"),
                                                            f.clone(),
                                                            opt.label().to_string(),
                                                        )
                                                    })
                                                })
                                                .collect();
                                            let lb_entity = entity.clone();
                                            let lb_field = field.name.clone();
                                            let lb_options = field.options.clone();
                                            RadioGroup::new(control_id, field.name.clone(), items)
                                                .selected(selected)
                                                .dark(dark)
                                                .on_change(move |idx, _, cx| {
                                                    if let Some(opt) = lb_options.get(idx) {
                                                        let export = opt.export.clone();
                                                        lb_entity.update(cx, |this, cx| {
                                                            if let Some(draft) =
                                                                this.forms_draft.as_mut()
                                                            {
                                                                draft.set_choice(&lb_field, export);
                                                            }
                                                            cx.notify();
                                                        });
                                                    }
                                                })
                                                .into_any_element()
                                        }
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                _ => div().into_any_element(),
                            }
                        };

                        list_rows.push(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .py(px(4.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(palette.border))
                                .child(title_block)
                                .child(div().w_full().min_w_0().child(control_el))
                                .into_any_element(),
                        );
                    }
                }

                if self.forms_focus_pending {
                    self.forms_focus_pending = false;
                    self.forms_focus_field = None;
                    let target = requested_focus
                        .or(first_editable_focus)
                        .unwrap_or_else(|| self.forms_close_focus.clone());
                    window.defer(cx, move |window, cx| {
                        window.focus(&target, cx);
                        window.refresh();
                    });
                }

                forms_tab_order.push(self.forms_cancel_focus.clone());
                if !self.operation_pending && !self.document_signed {
                    forms_tab_order.push(self.forms_add_focus.clone());
                }
                if !self.operation_pending
                    && !self.document_signed
                    && draft_snapshot
                        .as_ref()
                        .is_some_and(|d| !d.doc.fields.is_empty())
                {
                    forms_tab_order.push(self.forms_flatten_focus.clone());
                }
                if !self.document_signed && changed_count > 0 {
                    forms_tab_order.push(self.forms_apply_focus.clone());
                }

                let mut grid_rows = Vec::new();
                let mut row_iter = list_rows.into_iter();
                while let Some(left) = row_iter.next() {
                    let right = row_iter
                        .next()
                        .unwrap_or_else(|| div().flex_1().min_w_0().into_any_element());
                    grid_rows.push(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(8.))
                            .child(left)
                            .child(right)
                            .into_any_element(),
                    );
                }

                let list = if grid_rows.is_empty() {
                    div()
                        .id("forms-fields-list")
                        .w_full()
                        .py(px(20.))
                        .text_color(rgb(palette.text_2))
                        .child(header_note.clone())
                        .into_any_element()
                } else {
                    div()
                        .id("forms-fields-list")
                        .w_full()
                        .max_h(px(540.))
                        .overflow_y_scroll()
                        .pb(px(90.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(grid_rows)
                        .into_any_element()
                };

                let status_note = self.message.clone();
                let signed_note = self
                    .document_signed
                    .then(|| i18n::t("errors.BLOCKED_BY_SIGNATURE"));
                let close_entity = entity.clone();
                let add_entity = entity.clone();
                let cancel_entity = entity.clone();
                let flatten_entity = entity.clone();
                let apply_entity = entity.clone();
                let field_count = draft_snapshot.as_ref().map_or(0, |d| d.doc.fields.len());

                Some(
                    Dialog::new("forms", i18n::t("forms.title"), Width::Xl, dark)
                        .close(
                            "forms-close",
                            self.forms_close_focus.clone(),
                            i18n::t("common.close"),
                        )
                        .tab_order(forms_tab_order)
                        .return_focus(self.focus.clone())
                        .on_dismiss(move |window, cx| {
                            close_entity.update(cx, |this, cx| this.close_forms_dialog(window, cx));
                        })
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .text_xs()
                                        .text_color(rgb(palette.text_2))
                                        .child(header_note)
                                        .when(has_xfa, |row| row.child("XFA")),
                                )
                                .child(
                                    Button::new("forms-add-field", self.forms_add_focus.clone())
                                        .icon("icons/plus.svg")
                                        .label(i18n::t("forms.addField"))
                                        .size(ButtonSize::Sm)
                                        .variant(Variant::Secondary)
                                        .disabled(self.operation_pending || self.document_signed)
                                        .dark(dark)
                                        .on_click(move |_, _, cx| {
                                            add_entity.update(cx, |this, cx| {
                                                this.begin_form_draw_mode(cx)
                                            });
                                        }),
                                ),
                        )
                        .when_some(signed_note, |dialog, text| {
                            dialog.child(
                                div()
                                    .id("forms-signed-warning")
                                    .text_xs()
                                    .text_color(rgb(palette.accent))
                                    .child(text),
                            )
                        })
                        .child(list)
                        .when_some(status_note, |dialog, text| {
                            dialog.child(
                                div()
                                    .id("forms-error")
                                    .text_xs()
                                    .text_color(rgb(palette.accent))
                                    .child(text),
                            )
                        })
                        .action(
                            Button::new("forms-cancel", self.forms_cancel_focus.clone())
                                .label(i18n::t("common.close"))
                                .dark(dark)
                                .on_click(move |_, window, cx| {
                                    cancel_entity
                                        .update(cx, |this, cx| this.close_forms_dialog(window, cx));
                                }),
                        )
                        .action(
                            Button::new("forms-flatten", self.forms_flatten_focus.clone())
                                .icon("icons/layers.svg")
                                .label(i18n::t("forms.flatten"))
                                .variant(Variant::Secondary)
                                .disabled(
                                    self.operation_pending
                                        || field_count == 0
                                        || self.document_signed,
                                )
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    flatten_entity
                                        .update(cx, |this, cx| this.open_forms_flatten_prompt(cx));
                                }),
                        )
                        .action(
                            Button::new("forms-apply", self.forms_apply_focus.clone())
                                .label(i18n::t("forms.apply"))
                                .variant(Variant::Primary)
                                .disabled(
                                    self.operation_pending
                                        || changed_count == 0
                                        || self.document_signed,
                                )
                                .dark(dark)
                                .on_click(move |_, _, cx| {
                                    apply_entity.update(cx, |this, cx| this.apply_forms_dialog(cx));
                                }),
                        )
                        .into_any_element(),
                )
            }
        } else {
            None
        };
        let scanning = self.scanning();
        let source_warning = self.source_warning.map(|verdict| {
            let (body, title) = match verdict {
                Verdict::Changed => (i18n::t("sourceGuard.changed"), i18n::t("sourceGuard.title")),
                Verdict::Missing => (i18n::t("sourceGuard.missing"), i18n::t("sourceGuard.title")),
                Verdict::Unreadable => (
                    i18n::t("sourceGuard.unreadable"),
                    i18n::t("sourceGuard.title"),
                ),
                Verdict::Same => (String::new(), String::new()),
            };
            (body, title)
        });
        crate::debug::set_source_warning(
            source_warning
                .as_ref()
                .map(|(body, title)| (title.as_str(), body.as_str())),
        );
        let source_banner = source_warning.map(|(body, title)| {
            let review = entity.clone();
            let reopen = entity.clone();
            let path = self.source_path.clone();
            div()
                .w_full()
                .px(px(16.))
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(rgb(palette.surface))
                .text_color(rgb(palette.text))
                // min_w_0: không có thì dòng chữ dài không co lại, đẩy hai nút ra ngoài cửa sổ.
                .child(div().flex_1().min_w_0().child(format!("{title}: {body}")))
                .child(
                    Button::new("source-warning-review", self.source_warning_review.clone())
                        .label(i18n::t("sourceGuard.review"))
                        .on_click(move |_, window, cx| {
                            review.update(cx, |this, cx| {
                                this.source_warning = None;
                                // Nút vừa bấm biến mất cùng dải cảnh báo: trả tiêu điểm về viewer,
                                // nếu không phím tắt (xoay, hoàn tác, lưu) không còn tới được.
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })
                        }),
                )
                .child(
                    Button::new("source-warning-reopen", self.source_warning_reopen.clone())
                        .label(i18n::t("sourceGuard.reopen"))
                        .variant(Variant::Primary)
                        .on_click(move |_, window, cx| {
                            reopen.update(cx, |this, cx| {
                                this.source_warning = None;
                                if let Some(path) = path.clone() {
                                    this.open_path(path, cx);
                                }
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })
                        }),
                )
        });
        let label = if self.find.is_active() {
            self.counter_label(scanning)
        } else {
            String::new()
        };
        let retry_reload = self.edit_blocked.then(|| {
            let entity = entity.clone();
            Button::new("viewer-retry-reload", self.retry_reload_focus.clone())
                .label(i18n::t("editor.reloadRevision"))
                .variant(Variant::Primary)
                .size(ButtonSize::Sm)
                .dark(dark)
                .disabled(self.operation_pending || self.switch_rx.is_some())
                .on_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.retry_revision_reload(cx))
                })
        });
        let toolbar_divider = || {
            div()
                .w(px(1.))
                .h(px(16.))
                .mx(px(4.))
                .flex_none()
                .bg(rgb(palette.border))
        };
        let doc_disabled = self.operation_pending
            || self.switch_rx.is_some()
            || self.edit_blocked
            || self.doc.is_none();
        let draw_swatch_color = Self::draw_color_rgb(&self.draw_color);
        let toolbar = div()
            .w_full()
            .h(px(TOOLBAR_H))
            .px(px(12.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .overflow_hidden()
            .bg(rgb(palette.surface))
            .text_color(rgb(palette.text))
            .border_b_1()
            .border_color(rgb(palette.border))
            // Nhóm 1: Lịch sử & Lưu
            .child(
                Button::new("viewer-undo", self.undo_focus.clone())
                    .icon("icons/undo-2.svg")
                    .aria_label(i18n::t("editor.undo"))
                    .variant(Variant::Ghost)
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(
                        self.operation_pending
                            || self.switch_rx.is_some()
                            || self.edit_blocked
                            || !self.can_undo,
                    )
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |this, cx| this.begin_edit(EditOperation::Undo, cx))
                        }
                    }),
            )
            .child(
                Button::new("viewer-redo", self.redo_focus.clone())
                    .icon("icons/redo-2.svg")
                    .aria_label(i18n::t("editor.redo"))
                    .variant(Variant::Ghost)
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(
                        self.operation_pending
                            || self.switch_rx.is_some()
                            || self.edit_blocked
                            || !self.can_redo,
                    )
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |this, cx| this.begin_edit(EditOperation::Redo, cx))
                        }
                    }),
            )
            .child(
                Button::new("viewer-save", self.save_focus.clone())
                    .icon("icons/save.svg")
                    .aria_label(i18n::t("editor.save"))
                    .variant(if self.dirty {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(
                        self.operation_pending
                            || self.switch_rx.is_some()
                            || self.edit_blocked
                            || self.session_id.is_none(),
                    )
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.request_save(crate::paragraph_session::SaveKind::Save, cx)
                            })
                        }
                    }),
            )
            .child(toolbar_divider())
            // Nhóm 2: Thu phóng
            .child(
                Button::new("zoom-out", cx.focus_handle())
                    .icon("icons/zoom-out.svg")
                    .aria_label("Thu nhỏ")
                    .variant(Variant::Ghost)
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(self.doc.is_none())
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |v, cx| {
                                v.zoom_by(1.0 / ZOOM_STEP);
                                cx.notify();
                            })
                        }
                    }),
            )
            .child(
                div()
                    .w(px(68.))
                    .h(px(chef_theme::shared::CONTROL_H_SM))
                    .flex_none()
                    .rounded(px(chef_theme::shared::RADIUS_SM))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.canvas))
                    .child(self.zoom_input.clone()),
            )
            .child(
                Button::new("zoom-in", cx.focus_handle())
                    .icon("icons/zoom-in.svg")
                    .aria_label("Phóng to")
                    .variant(Variant::Ghost)
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(self.doc.is_none())
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |v, cx| {
                                v.zoom_by(ZOOM_STEP);
                                cx.notify();
                            })
                        }
                    }),
            )
            .child(toolbar_divider())
            .when(self.selection.is_some(), |toolbar| {
                let highlight_entity = entity.clone();
                let underline_entity = entity.clone();
                let strike_entity = entity.clone();
                let color_entity = entity.clone();
                toolbar
                    .child(
                        Button::new("markup-highlight", cx.focus_handle())
                            .icon("icons/highlighter.svg")
                            .aria_label(i18n::t("annots.highlight"))
                            .variant(Variant::Ghost)
                            .size(ButtonSize::Sm)
                            .dark(dark)
                            .disabled(doc_disabled)
                            .on_click(move |_, _, cx| {
                                highlight_entity.update(cx, |this, cx| {
                                    this.begin_text_markup(crate::annots::MarkupKind::Highlight, cx)
                                })
                            }),
                    )
                    .child(
                        Button::new("markup-underline", cx.focus_handle())
                            .icon("icons/underline.svg")
                            .aria_label(i18n::t("annots.underline"))
                            .variant(Variant::Ghost)
                            .size(ButtonSize::Sm)
                            .dark(dark)
                            .disabled(doc_disabled)
                            .on_click(move |_, _, cx| {
                                underline_entity.update(cx, |this, cx| {
                                    this.begin_text_markup(crate::annots::MarkupKind::Underline, cx)
                                })
                            }),
                    )
                    .child(
                        Button::new("markup-strike", cx.focus_handle())
                            .icon("icons/strikethrough.svg")
                            .aria_label(i18n::t("annots.strike"))
                            .variant(Variant::Ghost)
                            .size(ButtonSize::Sm)
                            .dark(dark)
                            .disabled(doc_disabled)
                            .on_click(move |_, _, cx| {
                                strike_entity.update(cx, |this, cx| {
                                    this.begin_text_markup(crate::annots::MarkupKind::Strike, cx)
                                })
                            }),
                    )
                    .child(
                        Button::new("markup-change-color", cx.focus_handle())
                            .icon("icons/palette.svg")
                            .aria_label(i18n::t("annots.changeColor"))
                            .variant(Variant::Ghost)
                            .size(ButtonSize::Sm)
                            .dark(dark)
                            .disabled(doc_disabled)
                            .on_click(move |_, _, cx| {
                                color_entity.update(cx, |this, cx| {
                                    this.begin_change_text_markup_color(
                                        crate::annots::MarkupKind::Highlight,
                                        cx,
                                    )
                                })
                            }),
                    )
                    .child(toolbar_divider())
            })
            .when(
                self.object_sel
                    .as_ref()
                    .is_some_and(|sel| sel.kind == "image"),
                |toolbar| {
                    let replace_entity = entity.clone();
                    let adjust_entity = entity.clone();
                    toolbar
                        .child(
                            Button::new("image-replace", cx.focus_handle())
                                .icon("icons/image.svg")
                                .label(i18n::t("objects.image.replace"))
                                .variant(Variant::Ghost)
                                .size(ButtonSize::Sm)
                                .dark(dark)
                                .disabled(doc_disabled)
                                .on_click(move |_, _, cx| {
                                    replace_entity
                                        .update(cx, |this, cx| this.replace_selected_image(cx))
                                }),
                        )
                        .child(
                            Button::new("image-adjust", cx.focus_handle())
                                .icon("icons/sliders-horizontal.svg")
                                .label(i18n::t("objects.image.adjust"))
                                .variant(Variant::Ghost)
                                .size(ButtonSize::Sm)
                                .dark(dark)
                                .disabled(doc_disabled)
                                .on_click(move |_, _, cx| {
                                    adjust_entity.update(cx, |this, cx| this.open_image_adjust(cx))
                                }),
                        )
                        .child(toolbar_divider())
                },
            )
            // Nhóm 3: Sửa chữ, chú thích & Chọn đối tượng
            .child(
                Button::new(crate::edit_mode::BUTTON_ID, cx.focus_handle())
                    .icon("icons/type.svg")
                    .aria_label(i18n::t(crate::edit_mode::button_label_key(
                        self.text_edit.active,
                    )))
                    .size(ButtonSize::Sm)
                    .variant(if self.text_edit.active {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    // Tắt luôn được, kể cả khi viewer đang bận (chế độ không bị kẹt).
                    .disabled(doc_disabled && !self.text_edit.active)
                    .on_click({
                        let text_entity = entity.clone();
                        move |_, _, cx| text_entity.update(cx, |this, cx| this.toggle_text_edit(cx))
                    }),
            )
            .child(
                Button::new("object-select", cx.focus_handle())
                    .icon("icons/mouse-pointer-2.svg")
                    .aria_label(if self.object_mode {
                        "Chọn đối tượng: Bật"
                    } else {
                        "Chọn đối tượng: Tắt"
                    })
                    .size(ButtonSize::Sm)
                    .variant(if self.object_mode {
                        Variant::Primary
                    } else {
                        Variant::Ghost
                    })
                    .dark(dark)
                    .disabled(doc_disabled)
                    .on_click({
                        let object_entity = entity.clone();
                        move |_, _, cx| {
                            object_entity.update(cx, |this, cx| this.toggle_object_mode(cx))
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new("draw-tool", cx.focus_handle())
                            .icon("icons/pencil.svg")
                            .aria_label(self.draw_tool_label())
                            .size(ButtonSize::Sm)
                            .variant(if self.draw_tool.is_some() || self.draw_menu_open {
                                Variant::Primary
                            } else {
                                Variant::Ghost
                            })
                            .dark(dark)
                            .disabled(doc_disabled)
                            .on_click({
                                let draw_entity = entity.clone();
                                move |_, _, cx| {
                                    draw_entity.update(cx, |this, cx| this.toggle_draw_menu(cx))
                                }
                            }),
                    )
                    .when(self.draw_tool.is_some(), |row| {
                        row.child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded(px(999.))
                                .bg(rgb(draw_swatch_color)),
                        )
                    }),
            )
            .child(
                Button::new("notes-manager", cx.focus_handle())
                    .icon("icons/sticky-note.svg")
                    .aria_label(i18n::t("notes.open"))
                    .variant(if self.notes_open {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    })
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .disabled(doc_disabled)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| entity.update(cx, |this, cx| this.open_notes_editor(cx))
                    }),
            )
            .children(retry_reload)
            .child(div().flex_1().min_w(px(8.)))
            // Nhóm 4: Tìm kiếm & Xem thêm
            .child(
                div()
                    .w(px(192.))
                    .h(px(chef_theme::shared::CONTROL_H_SM))
                    .flex_none()
                    .rounded(px(chef_theme::shared::RADIUS_SM))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.canvas))
                    .child(self.search.clone()),
            )
            .when(!label.is_empty(), |toolbar| {
                toolbar.child(
                    div()
                        .flex_none()
                        .px(px(4.))
                        .text_size(px(chef_theme::shared::TEXT_XS))
                        .text_color(rgb(palette.text_2))
                        .child(label),
                )
            })
            .child(
                Button::new("viewer-more", cx.focus_handle())
                    .icon("icons/ellipsis.svg")
                    .aria_label("Công cụ và chế độ xem")
                    .variant(Variant::Ghost)
                    .size(ButtonSize::Sm)
                    .dark(dark)
                    .on_click({
                        let entity = entity.clone();
                        move |_, window, cx| {
                            entity.update(cx, |v, cx| v.toggle_toolbar_more(window, cx))
                        }
                    }),
            );
        let page_context = self
            .page_context_at
            .map(|(x, y)| self.page_context_menu(x, y, dark, cx));
        let toolbar_more = self
            .toolbar_more_at
            .map(|(x, y)| self.toolbar_more_menu(x, y, dark, cx));
        let draw_popover = self.draw_menu_open.then(|| {
            div()
                .absolute()
                .top(px(TOOLBAR_H + 4.0))
                .left(px(276.0))
                .child(self.draw_popover(dark, cx))
        });
        let page_context_root = self.page_context_root.clone();
        let props_typing = self
            .props_inputs
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let root =
            div()
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .bg(rgb(palette.canvas))
                // Ô của bảng thuộc tính đang gõ: mũi tên và Delete là của ô, không nhích hay xóa đối tượng.
                .key_context(if self.object_sel.is_some() && !props_typing {
                    "Viewer ObjectSelected"
                } else {
                    "Viewer"
                })
                .track_focus(&self.focus)
                .on_children_prepainted(move |bounds, window, _| {
                    if let Some(first) = bounds.first() {
                        let viewport = window.viewport_size();
                        let x = first.origin.x.as_f32();
                        let y = first.origin.y.as_f32();
                        page_context_root.set(Some((
                            x,
                            y,
                            (viewport.width.as_f32() - x).max(0.0),
                            (viewport.height.as_f32() - y).max(0.0),
                        )));
                    }
                })
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                    if this.step_form_widget_focus(true, window, cx) {
                        cx.stop_propagation();
                    } else {
                        cx.propagate();
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusPrev, window, cx| {
                    if this.step_form_widget_focus(false, window, cx) {
                        cx.stop_propagation();
                    } else {
                        cx.propagate();
                    }
                }))
                .on_action(cx.listener(|this, _: &ActivateFormWidget, window, cx| {
                    if this.text_edit.session.is_some() || this.text_edit.draft.is_some() {
                        // Khung sửa hay khung chữ mới đang mở: phím cách là chữ gõ vào khung, không phải lệnh
                        // của viewer.
                        cx.propagate();
                        return;
                    }
                    if this.activate_focused_form_widget(window, cx) || this.request_text_edit(cx) {
                        cx.stop_propagation();
                    } else {
                        cx.propagate();
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                    this.focus_search(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SelectAllText, _window, cx| {
                    this.select_all_text(cx);
                }))
                .on_action(cx.listener(|this, _: &SelectAllTextDocument, _window, cx| {
                    this.select_all_text_document(cx);
                }))
                .on_action(cx.listener(|this, _: &CopySelection, _window, cx| {
                    this.copy_selection(cx);
                }))
                .on_action(cx.listener(|this, _: &ZoomIn, _window, cx| {
                    this.zoom_by(ZOOM_STEP);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ZoomOut, _window, cx| {
                    this.zoom_by(1.0 / ZOOM_STEP);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ZoomReset, _window, cx| {
                    this.reset_zoom();
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ZoomFitPage, _window, cx| {
                    this.fit_to_page();
                    cx.notify();
                }))
                .on_action(
                    cx.listener(|this, _: &RotateViewLeft, _window, cx| this.rotate_view(-1, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &RotateViewRight, _window, cx| this.rotate_view(1, cx)),
                )
                .on_action(cx.listener(|this, _: &FocusZoomInput, window, cx| {
                    let input = this.zoom_input.read(cx).focus_handle(cx);
                    window.focus(&input, cx);
                }))
                .on_action(cx.listener(|this, _: &NextPage, _window, cx| {
                    this.go_page(1);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &PrevPage, _window, cx| {
                    this.go_page(-1);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SlideNext, _window, cx| {
                    if this.page_mode == PageMode::Slideshow {
                        this.go_page(1);
                    }
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SlidePrevious, _window, cx| {
                    if this.page_mode == PageMode::Slideshow {
                        this.go_page(-1);
                    }
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SetTwoPage, _window, cx| {
                    this.set_page_mode(PageMode::TwoPage, cx)
                }))
                .on_action(cx.listener(|this, _: &SetBook, _window, cx| {
                    this.set_page_mode(PageMode::Book, cx)
                }))
                .on_action(cx.listener(|this, _: &SetContinuous, _window, cx| {
                    this.set_page_mode(PageMode::Continuous, cx)
                }))
                .on_action(cx.listener(|this, _: &SetSlideshow, window, cx| {
                    this.enter_slideshow(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ExitSlideshow, window, cx| {
                    if this.draw_menu_open {
                        this.draw_menu_open = false;
                        cx.notify();
                    } else if this.forms_drawing || this.forms_draw_drag.is_some() {
                        this.forms_drawing = false;
                        this.forms_draw_drag = None;
                        this.message = None;
                        cx.notify();
                    } else if this.draw_tool.is_some() || this.draw_gesture.is_some() {
                        this.draw_tool = None;
                        this.draw_gesture = None;
                        cx.notify();
                    } else if this.insert_image.is_some() || this.insert_image_drag.is_some() {
                        this.insert_image = None;
                        this.insert_image_drag = None;
                        cx.notify();
                    } else if this.object_drag.is_some() || this.object_sel.is_some() {
                        this.object_drag = None;
                        this.object_sel = None;
                        cx.notify();
                    } else if this.text_edit.session.is_some() {
                        // Esc khi tiêu điểm đã rời ô nhập (ví dụ sau khi bấm thanh công cụ): vẫn hủy khung.
                        this.cancel_text_session(cx);
                    } else if this.text_edit.active
                        && (this.text_edit.selection.is_some() || this.text_edit.adding_text)
                    {
                        this.text_edit.set_selection(None);
                        this.text_edit.adding_text = false;
                        cx.notify();
                    } else if this.page_mode == PageMode::Slideshow {
                        this.exit_slideshow(window, cx);
                    } else if this.focused_form_widget.is_some() {
                        this.focused_form_widget = None;
                        cx.notify();
                    }
                }))
                .on_action(cx.listener(|_this, _: &ToggleFullscreen, window, cx| {
                    window.toggle_fullscreen();
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ToggleNight, _window, cx| {
                    this.toggle_night();
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &OpenProperties, window, cx| {
                    this.open_properties(window, cx);
                }))
                .on_action(cx.listener(|this, _: &PrintDocument, window, cx| {
                    this.print_document(window, cx);
                }))
                .on_action(cx.listener(|this, _: &EditBookmarks, _window, cx| {
                    this.open_bookmarks_editor(cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleTextEdit, _window, cx| {
                    this.toggle_text_edit(cx);
                }))
                .on_action(cx.listener(|this, _: &AddText, _window, cx| {
                    this.add_text_mode(cx);
                }))
                .on_action(cx.listener(|this, _: &OpenForms, _window, cx| {
                    this.open_forms_dialog(None, cx);
                }))
                .on_action(cx.listener(|this, _: &AddFormField, _window, cx| {
                    this.begin_form_draw_mode(cx);
                }))
                .on_action(cx.listener(|this, _: &FlattenForms, _window, cx| {
                    this.open_forms_flatten_prompt(cx);
                }))
                .on_action(
                    cx.listener(|this, _: &RotatePage, _window, cx| this.begin_rotate_page(90, cx)),
                )
                .on_action(cx.listener(|this, _: &RotatePageLeft, _window, cx| {
                    this.begin_rotate_page(270, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &DeletePages, _window, cx| this.begin_delete_pages(cx)),
                )
                .on_action(
                    cx.listener(|this, _: &ObjectDelete, _window, cx| this.object_delete(cx)),
                )
                .on_action(cx.listener(|this, _: &ObjectNudgeLeft, _window, cx| {
                    this.object_nudge(-1.0, 0.0, cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectNudgeRight, _window, cx| {
                    this.object_nudge(1.0, 0.0, cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectNudgeUp, _window, cx| {
                    this.object_nudge(0.0, -1.0, cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectNudgeDown, _window, cx| {
                    this.object_nudge(0.0, 1.0, cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectToFront, _window, cx| {
                    this.object_reorder(crate::objects::Order::Front, cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectRemoveSimilar, _window, cx| {
                    this.object_remove_similar(cx)
                }))
                .on_action(cx.listener(|this, _: &ObjectToBack, _window, cx| {
                    this.object_reorder(crate::objects::Order::Back, cx)
                }))
                .on_action(cx.listener(|this, _: &DuplicatePages, _window, cx| {
                    this.begin_duplicate_pages(cx)
                }))
                .on_action(cx.listener(|this, _: &InsertBlankBefore, _window, cx| {
                    this.begin_insert_blank(false, cx)
                }))
                .on_action(cx.listener(|this, _: &InsertBlankAfter, _window, cx| {
                    this.begin_insert_blank(true, cx)
                }))
                .on_action(cx.listener(|this, _: &InsertPagesFromFile, _window, cx| {
                    this.begin_insert_from_file(cx)
                }))
                .on_action(cx.listener(|this, _: &OpenMerge, window, cx| {
                    this.open_process(ProcessKind::Merge, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenSplit, window, cx| {
                    this.open_process(ProcessKind::Split, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenCropResize, window, cx| {
                    this.open_process(ProcessKind::Crop, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenRemoveBlank, window, cx| {
                    this.open_process(ProcessKind::RemoveBlank, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenGridSplit, window, cx| {
                    this.open_process(ProcessKind::GridSplit, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenOpDialog, window, cx| {
                    let pending = cx.try_global::<PendingOp>().map(|p| (p.0, p.1.clone()));
                    if let Some((index, values)) = pending {
                        this.pending_op_values = values;
                        this.open_process(ProcessKind::Op(index), window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &OpenPickerDialog, window, cx| {
                    let index = cx.try_global::<PendingPicker>().map(|p| p.0);
                    if let Some(index) = index {
                        this.open_process(ProcessKind::Picker(index), window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &OpenCustomDialog, window, cx| {
                    let index = cx.try_global::<PendingCustom>().map(|p| p.0);
                    if let Some(index) = index {
                        this.open_process(ProcessKind::Custom(index), window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &OpenSmartSplit, window, cx| {
                    this.open_process(ProcessKind::SmartSplit, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ReplaceSelectedPages, _window, cx| {
                    this.begin_replace_pages(cx)
                }))
                .on_action(
                    cx.listener(|this, _: &ExtractPages, _window, cx| this.begin_extract_pages(cx)),
                )
                .on_action(cx.listener(|this, _: &SelectAllPages, _window, cx| {
                    this.page_selection = PageSelection::select_all(this.page_sizes.len());
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &InvertPageSelection, _window, cx| {
                    this.page_selection = this.page_selection.invert(this.page_sizes.len());
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SelectOddPages, _window, cx| {
                    this.page_selection =
                        PageSelection::select_by_parity(this.page_sizes.len(), PageParity::Odd);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SelectEvenPages, _window, cx| {
                    this.page_selection =
                        PageSelection::select_by_parity(this.page_sizes.len(), PageParity::Even);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ClearPageSelection, _window, cx| {
                    this.page_selection = PageSelection::empty();
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &UndoEdit, _window, cx| {
                    this.begin_edit(EditOperation::Undo, cx)
                }))
                .on_action(cx.listener(|this, _: &RedoEdit, _window, cx| {
                    this.begin_edit(EditOperation::Redo, cx)
                }))
                .on_action(cx.listener(|this, _: &SaveEdit, _window, cx| {
                    this.request_save(crate::paragraph_session::SaveKind::Save, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenFindReplace, window, cx| {
                    if let Some(index) = crate::custom_dialogs::CUSTOM
                        .iter()
                        .position(|spec| spec.kind == crate::custom_dialogs::Custom::FindReplace)
                    {
                        this.open_process(ProcessKind::Custom(index), window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &SaveEditAs, _window, cx| {
                    this.request_save(crate::paragraph_session::SaveKind::SaveAs, cx)
                }))
                .on_action(cx.listener(|this, _: &RetryRevisionReload, _window, cx| {
                    this.retry_revision_reload(cx)
                }))
                .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _window, cx| {
                    this.draw_gesture = None;
                    let dy = ev.delta.pixel_delta(px(LINE_PX)).y.as_f32();
                    this.scroll_by(dy);
                    cx.notify();
                }));

        let (vw, vh) = self.viewport;
        let scale = window.scale_factor();
        let page_viewport_w = (vw - SIDEBAR_WIDTH).max(1.0);
        let fit_page_target = if self.fit_page && self.page_mode != PageMode::Slideshow {
            let page = self
                .spread
                .as_ref()
                .and_then(|s| {
                    fit_anchor_page(
                        s,
                        self.scroll_y,
                        (vh - TOOLBAR_H - FOOTER_H).max(0.0),
                        page_viewport_w,
                    )
                })
                .unwrap_or(0);
            Some((
                page,
                self.fit_group_zoom(page, page_viewport_w, (vh - TOOLBAR_H - FOOTER_H).max(0.0)),
            ))
        } else {
            None
        };
        let Some(layout) = self.layout.as_mut() else {
            crate::debug::set_links_overlay(serde_json::Value::Array(Vec::new()));
            crate::debug::set_hovered_link(None);
            crate::debug::set_object_selection(None);
            crate::debug::set_type_filter(serde_json::Value::Null);
            crate::debug::set_forms_view(self.forms_view_debug(
                Vec::new(),
                forms_focused_field.as_deref(),
                None,
            ));
            let text = self.message.clone().unwrap_or_default();
            return root
                .child(toolbar)
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(palette.text_2))
                        .child(text),
                )
                .children(props_dialog)
                .children(process_dialog.clone())
                .children(password_dialog)
                .children(bookmark_dialog)
                .children(notes_dialog)
                .children(links_dialog)
                .children(layers_dialog)
                .children(image_adjust_dialog)
                .children(forms_dialog);
        };
        let content_vh = (vh - TOOLBAR_H - FOOTER_H).max(0.0);
        if self.fit_width && self.page_mode != PageMode::Slideshow && page_viewport_w > 0.0 {
            let fit = if let Some(spread) = self.spread.as_ref() {
                spread.fit_width_zoom(page_viewport_w, FIT_WIDTH_MARGIN)
            } else {
                layout.fit_width_zoom(page_viewport_w, FIT_WIDTH_MARGIN)
            };
            if (fit - layout.zoom()).abs() > 1e-6 {
                let spread_anchor = self
                    .spread
                    .as_ref()
                    .and_then(|s| reload::capture_spread(s, self.scroll_y, content_vh));
                let layout_anchor = reload::capture(layout, self.scroll_y, content_vh);
                layout.set_zoom(fit);
                if let Some(spread) = self.spread.as_mut() {
                    spread.set_zoom(fit);
                }
                if self.scroll_y > 0.0 {
                    if let (Some(spread), Some(anchor)) = (self.spread.as_ref(), spread_anchor) {
                        if let (Some(row_top), Some(row_h)) = (
                            spread.row_top_for_page(anchor.page),
                            spread.row_height_for_page(anchor.page),
                        ) {
                            self.scroll_y = row_top + anchor.row_fraction * row_h;
                        }
                    } else if let Some(anchor) = layout_anchor {
                        let (_, page_h) = layout.page_px(anchor.page);
                        self.scroll_y =
                            layout.page_top(anchor.page) + anchor.page_fraction * page_h;
                    }
                }
            }
        }
        if let Some((page, fit)) = fit_page_target {
            if (fit - layout.zoom()).abs() > 1e-6 {
                layout.set_zoom(fit);
                if let Some(s) = self.spread.as_mut() {
                    s.set_zoom(fit);
                }
            }
            if let Some(top) = self.spread.as_ref().and_then(|s| s.page_scroll(page)) {
                self.scroll_y = top;
            }
        }
        let vh = (vh - TOOLBAR_H - FOOTER_H).max(0.0);
        if let Some(page) = self.goto_after_layout.take() {
            let top = self
                .spread
                .as_ref()
                .and_then(|s| s.page_scroll(page))
                .unwrap_or_else(|| layout.page_top(page));
            self.scroll_y = top;
        }
        self.scroll_y = if self.page_mode == PageMode::Slideshow {
            self.scroll_y
        } else {
            self.spread.as_ref().map_or_else(
                || layout.clamp_scroll(self.scroll_y, vh),
                |s| s.clamp_scroll(self.scroll_y, vh),
            )
        };
        if self.page_mode == PageMode::Slideshow {
            let slide = self.spread.as_ref().and_then(|spread| {
                spread
                    .visible_pages(self.scroll_y, vh)
                    .first()
                    .copied()
                    .map(|page| {
                        let fit = spread
                            .fit_page_zoom(page, page_viewport_w, vh, MARGIN)
                            .clamp(ZOOM_MIN, ZOOM_MAX);
                        (page, fit)
                    })
            });
            if let Some((page, fit)) = slide {
                if (fit - layout.zoom()).abs() > 1e-5 {
                    layout.set_zoom(fit);
                    if let Some(spread) = self.spread.as_mut() {
                        spread.set_zoom(fit);
                    }
                }
                self.scroll_y = self
                    .spread
                    .as_ref()
                    .and_then(|spread| spread.page_scroll(page))
                    .unwrap_or(0.0);
            }
        }
        let zoom = layout.zoom();
        let page_count = layout.page_count();
        let raster_key = (zoom * scale * 10_000.0).round() as u32;
        let owner = self.cache_owner;
        if raster_key != self.raster_key {
            self.raster_key = raster_key;
            self.pending.clear();
            self.stale = lock_shared_cache(&self.shared_cache)
                .owner_pages(owner)
                .into_iter()
                .collect();
        }

        // Vùng nhìn và vùng giữ bitmap. Các trang ngoài vùng giữ bị bỏ khỏi cache (R2).
        let visible: Vec<usize> = self
            .spread
            .as_ref()
            .map(|s| s.visible_pages(self.scroll_y, vh))
            .unwrap_or_else(|| layout.visible(self.scroll_y, vh).collect());
        let keep: Vec<usize> = self
            .spread
            .as_ref()
            .map(|s| s.buffered_pages(self.scroll_y, vh, BUFFER_PAGES))
            .unwrap_or_else(|| {
                layout
                    .full_scale_set(self.scroll_y, vh, BUFFER_PAGES)
                    .collect()
            });
        let geometry: Vec<(usize, f32, f32, f32, f32)> = visible
            .iter()
            .copied()
            .filter_map(|i| {
                if let Some(spread) = self.spread.as_ref() {
                    let r = spread.page_rect(i, page_viewport_w)?;
                    Some((i, r.x, r.y - self.scroll_y, r.width, r.height))
                } else {
                    let (w, h) = layout.page_px(i);
                    Some((
                        i,
                        ((page_viewport_w - w) / 2.0).max(0.0),
                        layout.page_top(i) - self.scroll_y,
                        w,
                        h,
                    ))
                }
            })
            .collect();
        let visible_set: std::collections::HashSet<usize> = visible.iter().copied().collect();
        let (outside, requests) = {
            let cache = lock_shared_cache(&self.shared_cache);
            let outside: Vec<usize> = cache
                .owner_pages(owner)
                .into_iter()
                .filter(|i| !keep.contains(i))
                .collect();
            let requests: Vec<(usize, u32, u32, bool)> = keep
                .iter()
                .copied()
                .filter(|i| {
                    (!cache.contains(owner, *i) || self.stale.contains(i))
                        && !self.pending.contains_key(i)
                })
                .map(|i| {
                    let (w, h) = layout.page_px(i);
                    (
                        i,
                        (w * scale).round() as u32,
                        (h * scale).round() as u32,
                        visible_set.contains(&i),
                    )
                })
                .collect();
            (outside, requests)
        };

        for i in outside {
            self.stale.remove(&i);
            if let Some(image) = self.cache_remove(i) {
                self.to_drop.push(image);
            }
        }
        for (index, width, height, is_visible) in requests {
            let est_bytes = (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4);
            if !is_visible && !self.cache_can_prefetch(est_bytes) {
                continue;
            }
            let Some(doc) = self.doc else { break };
            let (tx, rx) = channel();
            let id = self.handle.next_id();
            match self.handle.send(Job::Render {
                id,
                doc,
                index,
                width,
                height,
                reply: tx,
            }) {
                Ok(()) => {
                    self.pending.insert(index, rx);
                }
                Err(e) => self.message = Some(e),
            }
        }

        // The thumbnail pane has its own small cache and request set. It never borrows full-size
        // page images, and both retained results and outstanding work are limited to visible rows.
        let sidebar_layout = self
            .sidebar_layout
            .as_ref()
            .expect("sidebar layout follows document layout");
        let sidebar_height = (vh - SIDEBAR_HEADER_H).max(0.0);
        let organizer_height = (vh - SIDEBAR_HEADER_H).max(0.0);
        let organizer_size = (
            self.viewport.0.max(1.0).round() as u32,
            organizer_height.max(0.0).round() as u32,
        );
        if self.sidebar_grid && self.organizer_layout_size != Some(organizer_size) {
            self.page_grid = Some(GridLayout::organizer(
                &self.page_sizes,
                organizer_size.0 as f32,
                organizer_height,
            ));
            self.organizer_layout_size = Some(organizer_size);
        }
        let visible_thumbnail_rows = if self.sidebar_outline || self.sidebar_grid {
            self.sidebar_scroll_y = self.sidebar_scroll_y.clamp(
                0.0,
                (if self.sidebar_outline {
                    self.bookmarks.len() as f32 * 28.0
                } else {
                    self.page_grid
                        .as_ref()
                        .map_or(0.0, GridLayout::total_height)
                } - if self.sidebar_grid {
                    organizer_height
                } else {
                    sidebar_height
                })
                .max(0.0),
            );
            Vec::new()
        } else {
            self.sidebar_scroll_y = self.sidebar_scroll_y.clamp(
                0.0,
                (sidebar_layout.total_height() - sidebar_height).max(0.0),
            );
            sidebar_layout.visible_rows(self.sidebar_scroll_y, sidebar_height)
        };
        crate::debug::set_sidebar_scroll_y(self.sidebar_scroll_y);
        let visible_thumbnail_cells: Vec<(usize, f32, f32, f32, f32)> =
            if self.sidebar_grid && !self.sidebar_outline {
                self.page_grid
                    .as_ref()
                    .map(|layout| {
                        layout
                            .visible_cells(self.sidebar_scroll_y, organizer_height)
                            .into_iter()
                            .map(|cell| {
                                (
                                    cell.page_index,
                                    cell.left,
                                    cell.top,
                                    cell.width,
                                    cell.height,
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                visible_thumbnail_rows
                    .iter()
                    .map(|row| (row.page_index, 0.0, row.top, row.width, row.height))
                    .collect()
            };
        self.sidebar_visible = visible_thumbnail_cells
            .iter()
            .map(|(page_index, _, _, _, _)| *page_index)
            .collect();
        let visible_thumbnail_set: std::collections::HashSet<usize> =
            self.sidebar_visible.iter().copied().collect();
        let stale_thumbnails: Vec<usize> = self
            .thumbnail_cache
            .keys()
            .copied()
            .filter(|index| !visible_thumbnail_set.contains(index))
            .collect();
        for index in stale_thumbnails {
            if let Some(image) = self.thumbnail_cache.remove(&index) {
                self.to_drop.push(image);
            }
        }
        self.thumbnail_pending
            .retain(|index, _| visible_thumbnail_set.contains(index));
        for (page_index, _, _, width, height) in &visible_thumbnail_cells {
            if self.thumbnail_cache.contains_key(page_index)
                || self.thumbnail_pending.contains_key(page_index)
            {
                continue;
            }
            let Some(doc) = self.doc else { break };
            let cell_width = *width;
            let raster_width = if self.sidebar_grid {
                ORGANIZER_THUMB_WIDTH as u32
            } else {
                THUMBNAIL_RASTER_WIDTH
            };
            let width = (raster_width as f32 * scale).round().max(1.0) as u32;
            let (raw_w, raw_h) = self
                .page_sizes
                .get(*page_index)
                .copied()
                .unwrap_or((cell_width, *height));
            let height = (width as f32 * raw_h / raw_w).round().max(1.0) as u32;
            let (tx, rx) = channel();
            let id = self.handle.next_id();
            if self
                .handle
                .send(Job::Render {
                    id,
                    doc,
                    index: *page_index,
                    width,
                    height,
                    reply: tx,
                })
                .is_ok()
            {
                self.thumbnail_pending.insert(*page_index, rx);
            }
        }
        crate::debug::set_sidebar_thumbnail_count(
            self.thumbnail_cache.len(),
            self.thumbnail_pending.len(),
        );
        crate::debug::set_sidebar_state(
            self.sidebar_outline,
            self.sidebar_grid,
            self.bookmarks.len(),
        );

        crate::debug::set_viewer_stats(self.cache_len(), self.pending.len(), self.cache_bytes());
        crate::debug::set_viewer_cache_images(self.cache_image_ids());
        crate::debug::set_view(crate::debug::ViewSnapshot {
            zoom,
            scroll_y: self.scroll_y,
            viewport_h: vh,
            fit_width: self.fit_width,
            fit_page: self.fit_page,
            rotation: self.view_rotation,
            first_page: visible.first().copied().unwrap_or(0),
            page_count,
            kind: self.kind.map_or("", |k| k.as_str()),
            mode: match self.page_mode {
                PageMode::Continuous => "continuous",
                PageMode::TwoPage => "twoPage",
                PageMode::Book => "book",
                PageMode::Slideshow => "slideshow",
            },
            visible_pages: visible.clone(),
            fullscreen: window.is_fullscreen(),
        });
        crate::debug::set_page_selection(
            self.page_selection.selected(),
            self.page_selection.anchor(),
            self.page_selection.focus(),
        );
        crate::debug::set_find(
            self.find.query(),
            self.find.total(),
            self.find.current(),
            self.find.scanning(page_count),
        );
        let current = self.find.current().and_then(|k| self.find.locate(k));
        let (cb_x, cb_y, _, _) =
            self.content_bounds
                .get()
                .unwrap_or((SIDEBAR_WIDTH, TOOLBAR_H, 0.0, 0.0));
        let mut links_overlay = Vec::new();
        let mut forms_widgets_debug = Vec::new();
        let mut object_debug: Option<serde_json::Value> = None;
        let mut text_lines_debug = Vec::new();
        let mut text_outlines_debug = Vec::new();
        let mut text_frame_debug: Option<[f32; 4]> = None;
        let mut text_draft_frame_debug: Option<[f32; 4]> = None;
        let form_overlay_interactive = !self.object_mode
            && !self.text_edit.active
            && self.draw_tool.is_none()
            && self.insert_image.is_none()
            && self.link_form_mode.is_none()
            && !self.forms_drawing;
        let mut page0_rect: Option<[f32; 4]> = None;
        let mut children = Vec::new();
        for (i, x, y, w, h) in geometry {
            if i == 0 {
                page0_rect = Some([cb_x + x, cb_y + y, cb_x + x + w, cb_y + y + h]);
            }
            match self.cache_get(i) {
                Some(image) => children.push(
                    img(image)
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .into_any_element(),
                ),
                None => children.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .bg(rgb(palette.surface))
                        .border_1()
                        .border_color(rgb(palette.border))
                        .into_any_element(),
                ),
            }
            // Vùng chữ đã chọn trên trang này.
            if let Some(sel) = self.selection {
                let ((first_page, first), (last_page, last)) = sel.ordered();
                if (first_page..=last_page).contains(&i)
                    && let Some(text) = self.texts.get(&i)
                {
                    let start = if i == first_page { first } else { 0 };
                    let end = if i == last_page {
                        (last + 1).min(text.chars.len())
                    } else {
                        text.chars.len()
                    };
                    if start < end {
                        for rect in search::rects(&text.chars, start..end) {
                            let (left, top, right, bottom) =
                                self.rect_to_view(i, rect.left, rect.top, rect.right, rect.bottom);
                            children.push(
                                div()
                                    .absolute()
                                    .left(px(x + left * zoom))
                                    .top(px(y + top * zoom))
                                    .w(px((right - left) * zoom))
                                    .h(px((bottom - top) * zoom))
                                    .bg(rgba(palette.selection))
                                    .into_any_element(),
                            );
                        }
                    }
                }
            }
            // Chế độ Sửa chữ (R7.02): vùng bôi đen theo dòng của lõi và khung sửa đang mở.
            if self.text_edit.active
                || self.text_edit.session.is_some()
                || self.text_edit.draft.is_some()
            {
                if let Some(lines) = self.text_edit.lines.get(&i) {
                    for line in lines.iter().filter(|l| l.editable && !l.artifact) {
                        let [l, t, r, b] = line.bbox;
                        let (left, top, right, bottom) =
                            self.rect_to_view(i, l as f32, t as f32, r as f32, b as f32);
                        text_lines_debug.push(serde_json::json!({
                            "pageIndex": i,
                            "id": line.id,
                            "paragraphId": line.paragraph_id,
                            "text": line.text,
                            "fontName": line.font_name,
                            "bounds": [
                                cb_x + x + left * zoom,
                                cb_y + y + top * zoom,
                                (right - left) * zoom,
                                (bottom - top) * zoom
                            ],
                        }));
                    }
                }
                if let Some(lines) = self.text_edit.lines.get(&i) {
                    let open = self
                        .text_edit
                        .session
                        .as_ref()
                        .filter(|s| s.page_index == i)
                        .map(|s| s.paragraph_id.as_str());
                    for outline in crate::text_line::paragraph_outlines(lines, open) {
                        let [l, t, r, b] = outline.bbox;
                        let (left, top, right, bottom) =
                            self.rect_to_view(i, l as f32, t as f32, r as f32, b as f32);
                        // Viền nới 2 px ra ngoài chữ, như `tedit-para` của bản Electron.
                        let (ox, oy) = (x + left * zoom - 2.0, y + top * zoom - 2.0);
                        let (ow, oh) = ((right - left) * zoom + 4.0, (bottom - top) * zoom + 4.0);
                        text_outlines_debug.push(serde_json::json!({
                            "pageIndex": i,
                            "paragraphId": outline.paragraph_id,
                            "bounds": [cb_x + ox, cb_y + oy, ow, oh],
                        }));
                        children.push(
                            div()
                                .absolute()
                                .left(px(ox))
                                .top(px(oy))
                                .w(px(ow.max(1.0)))
                                .h(px(oh.max(1.0)))
                                .border_1()
                                .border_dashed()
                                .border_color(rgb(palette.accent))
                                .into_any_element(),
                        );
                    }
                }
                if self.text_edit.session.is_none() {
                    for rect in crate::text_replace::selection_boxes(&self.text_edit, i) {
                        let (left, top, right, bottom) = self.rect_to_view(
                            i,
                            rect.left as f32,
                            rect.top as f32,
                            (rect.left + rect.width) as f32,
                            (rect.top + rect.height) as f32,
                        );
                        children.push(
                            div()
                                .absolute()
                                .left(px(x + left * zoom))
                                .top(px(y + top * zoom))
                                .w(px(((right - left) * zoom).max(1.0)))
                                .h(px(((bottom - top) * zoom).max(1.0)))
                                .bg(rgba(palette.selection))
                                .into_any_element(),
                        );
                    }
                }
                if let Some(session) = self
                    .text_edit
                    .session
                    .as_ref()
                    .filter(|s| s.page_index == i)
                    && let Some([l, t, r, b]) = self.text_edit.lines.get(&i).and_then(|lines| {
                        crate::text_replace::paragraph_bbox(lines, &session.paragraph_id)
                    })
                {
                    let (left, top, right, _bottom) =
                        self.rect_to_view(i, l as f32, t as f32, r as f32, b as f32);
                    let font_px = (session.font_size as f32 * zoom).max(8.0);
                    let frame_w = ((right - left) * zoom + 8.0).max(120.0);
                    // Chữ dàn theo bề rộng đoạn trên trang (trừ viền 2 px mỗi bên), Enter xuống dòng cứng.
                    let wrap_w = frame_w - 4.0;
                    self.text_session_input
                        .update(cx, |area, cx| area.set_metrics(font_px, Some(wrap_w), cx));
                    let rows = self.text_session_input.read(cx).rows() as f32;
                    text_frame_debug = Some([
                        cb_x + x + left * zoom - 4.0,
                        cb_y + y + top * zoom - 3.0,
                        frame_w,
                        rows * (font_px * 1.3).max(8.0) + 4.0,
                    ]);
                    children.push(
                        div()
                            .id("tedit-session")
                            .absolute()
                            .left(px(x + left * zoom - 4.0))
                            .top(px(y + top * zoom - 3.0))
                            .w(px(frame_w))
                            .bg(rgb(palette.surface))
                            .border_2()
                            .border_color(rgb(palette.accent))
                            .rounded(px(3.0))
                            .text_color(rgb(palette.text))
                            // Bấm trong khung là gõ, không phải bấm ra ngoài (không ghi).
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.text_session_input.clone())
                            .into_any_element(),
                    );
                }
                // Khung chữ mới (Thêm văn bản, R7.07): góc trên-trái tại điểm đã bấm, chữ 12 pt theo tỉ lệ trang.
                if let Some(draft) = self.text_edit.draft.as_ref().filter(|d| d.page_index == i) {
                    let (dx, dy) = (draft.x as f32, draft.y as f32);
                    let (left, top, _, _) = self.rect_to_view(i, dx, dy, dx, dy);
                    let font_px = (crate::text_edit_state::NEW_TEXT_SIZE as f32 * zoom).max(8.0);
                    let frame_w = (crate::text_add::DRAFT_WIDTH_PT * zoom).max(80.0);
                    self.text_draft_input.update(cx, |area, cx| {
                        area.set_metrics(font_px, Some(frame_w - 6.0), cx)
                    });
                    let rows = self.text_draft_input.read(cx).rows().max(2) as f32;
                    let frame_h = rows * (font_px * 1.3).max(8.0) + 2.0;
                    text_draft_frame_debug = Some([
                        cb_x + x + left * zoom,
                        cb_y + y + top * zoom,
                        frame_w,
                        frame_h,
                    ]);
                    children.push(
                        div()
                            .id("tedit-draft")
                            .absolute()
                            .left(px(x + left * zoom))
                            .top(px(y + top * zoom))
                            .w(px(frame_w))
                            .min_h(px(frame_h))
                            .px(px(2.0))
                            .bg(rgba(0xffffff99))
                            .border_1()
                            .border_dashed()
                            .border_color(rgb(0x2563eb))
                            .text_color(rgb(0x000000))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.text_draft_input.clone())
                            .into_any_element(),
                    );
                }
            }
            // Tô sáng khớp tìm kiếm trên trang nhìn thấy; khớp đang chọn có màu đậm hơn.
            for (k, boxes) in self.find.matches_on(i).iter().enumerate() {
                let color = if current == Some((i, k)) {
                    palette.highlight_selected
                } else {
                    palette.highlight
                };
                for rect in boxes {
                    let (left, top, right, bottom) =
                        self.rect_to_view(i, rect.left, rect.top, rect.right, rect.bottom);
                    children.push(
                        div()
                            .absolute()
                            .left(px(x + left * zoom))
                            .top(px(y + top * zoom))
                            .w(px((right - left) * zoom))
                            .h(px((bottom - top) * zoom))
                            .bg(rgba(color))
                            .into_any_element(),
                    );
                }
            }
            for link in self.links.iter().filter(|l| l.page_index == i) {
                let (left, top, right, bottom) =
                    self.rect_to_view(i, link.rect[0], link.rect[1], link.rect[2], link.rect[3]);
                let sx = cb_x + x + left * zoom;
                let sy = cb_y + y + top * zoom;
                let sw = ((right - left) * zoom).max(1.0);
                let sh = ((bottom - top) * zoom).max(1.0);
                links_overlay.push(serde_json::json!({
                    "id": link.id,
                    "pageIndex": link.page_index,
                    "kind": link.kind,
                    "bounds": [sx, sy, sw, sh],
                }));
                if self.hovered_link.as_deref() == Some(link.id.as_str()) {
                    children.push(
                        div()
                            .id("link-hover-overlay")
                            .absolute()
                            .left(px(x + left * zoom))
                            .top(px(y + top * zoom))
                            .w(px(sw))
                            .h(px(sh))
                            .border_2()
                            .border_color(rgb(palette.accent))
                            .bg(rgba(palette.selection))
                            .cursor_pointer()
                            .into_any_element(),
                    );
                }
            }
            if let Some(sel) = self.object_sel.as_ref()
                && sel.page_index == i
            {
                let (preview_bbox, rotate_deg) = if let Some(drag) = self.object_drag.as_ref()
                    && drag.sel.id == sel.id
                    && drag.moved
                {
                    match drag.handle {
                        chef_viewer::handles::Handle::Body => {
                            let dx = drag.cur[0] - drag.start[0];
                            let dy = drag.cur[1] - drag.start[1];
                            (
                                [
                                    sel.bbox[0] + dx,
                                    sel.bbox[1] + dy,
                                    sel.bbox[2] + dx,
                                    sel.bbox[3] + dy,
                                ],
                                None,
                            )
                        }
                        chef_viewer::handles::Handle::Rotate => {
                            let deg = chef_viewer::handles::rotation_angle(
                                sel.bbox, drag.start, drag.cur, drag.shift,
                            )
                            .to_degrees();
                            (sel.bbox, Some(deg))
                        }
                        handle => (
                            chef_viewer::handles::resized_bbox(
                                sel.bbox, handle, drag.cur, drag.shift,
                            ),
                            None,
                        ),
                    }
                } else {
                    (sel.bbox, None)
                };
                let [left, top, right, bottom] = preview_bbox;
                let (left, top, right, bottom) = self.rect_to_view(i, left, top, right, bottom);
                children.push(
                    div()
                        .id("object-selection")
                        .absolute()
                        .left(px(x + left * zoom))
                        .top(px(y + top * zoom))
                        .w(px(((right - left) * zoom).max(1.0)))
                        .h(px(((bottom - top) * zoom).max(1.0)))
                        .border_2()
                        .border_color(rgb(palette.accent))
                        .into_any_element(),
                );
                let mut handles_map = serde_json::Map::new();
                for (idx, handle) in chef_viewer::handles::RESIZE_HANDLES.iter().enumerate() {
                    let [hx, hy] = chef_viewer::handles::handle_pos(preview_bbox, *handle, zoom);
                    let (vx, vy) = self.pdf_point_to_view(i, hx, hy);
                    let lx = x + vx * zoom;
                    let ly = y + vy * zoom;
                    let key = match handle {
                        chef_viewer::handles::Handle::NW => "nw",
                        chef_viewer::handles::Handle::N => "n",
                        chef_viewer::handles::Handle::NE => "ne",
                        chef_viewer::handles::Handle::E => "e",
                        chef_viewer::handles::Handle::SE => "se",
                        chef_viewer::handles::Handle::S => "s",
                        chef_viewer::handles::Handle::SW => "sw",
                        chef_viewer::handles::Handle::W => "w",
                        _ => unreachable!(),
                    };
                    handles_map.insert(key.into(), serde_json::json!([cb_x + lx, cb_y + ly]));
                    children.push(
                        div()
                            .id(format!("object-handle-{idx}"))
                            .absolute()
                            .left(px(lx - 4.0))
                            .top(px(ly - 4.0))
                            .w(px(8.0))
                            .h(px(8.0))
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(rgb(palette.accent))
                            .into_any_element(),
                    );
                }
                let [rx, ry] = chef_viewer::handles::handle_pos(
                    preview_bbox,
                    chef_viewer::handles::Handle::Rotate,
                    zoom,
                );
                let (rvx, rvy) = self.pdf_point_to_view(i, rx, ry);
                let rlx = x + rvx * zoom;
                let rly = y + rvy * zoom;
                let [nx, ny] = chef_viewer::handles::handle_pos(
                    preview_bbox,
                    chef_viewer::handles::Handle::N,
                    zoom,
                );
                let (nvx, nvy) = self.pdf_point_to_view(i, nx, ny);
                let nlx = x + nvx * zoom;
                let nly = y + nvy * zoom;
                let stem_x = rlx.min(nlx);
                let stem_y = rly.min(nly);
                let stem_w = (rlx - nlx).abs().max(1.0);
                let stem_h = (rly - nly).abs().max(1.0);
                children.push(
                    div()
                        .absolute()
                        .left(px(stem_x))
                        .top(px(stem_y))
                        .w(px(stem_w))
                        .h(px(stem_h))
                        .bg(rgb(palette.accent))
                        .into_any_element(),
                );
                children.push(
                    div()
                        .id("object-handle-rotate")
                        .absolute()
                        .left(px(rlx - 5.0))
                        .top(px(rly - 5.0))
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded_full()
                        .bg(rgb(0xffffff))
                        .border_2()
                        .border_color(rgb(palette.accent))
                        .into_any_element(),
                );
                if let Some(deg) = rotate_deg {
                    children.push(
                        div()
                            .id("object-rotate-readout")
                            .absolute()
                            .left(px(rlx + 10.0))
                            .top(px(rly - 8.0))
                            .text_color(rgb(palette.accent))
                            .child(format!("{deg:.0}°"))
                            .into_any_element(),
                    );
                }
                let [bx, by] = chef_viewer::handles::handle_pos(
                    preview_bbox,
                    chef_viewer::handles::Handle::Body,
                    zoom,
                );
                let (bvx, bvy) = self.pdf_point_to_view(i, bx, by);
                handles_map.insert("rotate".into(), serde_json::json!([cb_x + rlx, cb_y + rly]));
                handles_map.insert(
                    "body".into(),
                    serde_json::json!([cb_x + x + bvx * zoom, cb_y + y + bvy * zoom]),
                );
                object_debug = Some(serde_json::json!({
                    "id": sel.id,
                    "kind": sel.kind,
                    "pageIndex": sel.page_index,
                    "bbox": sel.bbox,
                    "handles": serde_json::Value::Object(handles_map),
                }));
            }
            let page_widgets = self.form_widgets.get(&i).cloned().unwrap_or_default();
            for fw in page_widgets {
                let (left, top, right, bottom) =
                    self.rect_to_view(i, fw.rect.left, fw.rect.top, fw.rect.right, fw.rect.bottom);
                let placed = crate::forms_overlay::place_widget(
                    x,
                    y,
                    (cb_x, cb_y),
                    (left, top, right, bottom),
                    zoom,
                );
                let a11y_role = crate::forms_overlay::widget_a11y_role(fw.kind);
                let label = crate::forms_overlay::widget_display_label(&fw);
                let hovered = self.hovered_form_widget.as_deref() == Some(fw.id.as_str());
                let focused = self.focused_form_widget.as_deref() == Some(fw.id.as_str());
                let active = hovered || focused;
                let (fill_rgba, border_rgb) = crate::forms_overlay::widget_visual_colors(
                    fw.kind,
                    fw.read_only,
                    fw.required,
                    active,
                    dark,
                );
                a11y::register(Registered {
                    id: fw.id.clone(),
                    role: a11y_role,
                    name: label,
                    disabled: fw.read_only,
                    focused,
                    hovered,
                    checked: fw.checked.map(|b| if b { "true" } else { "false" }),
                    value: fw.value.clone(),
                    bounds: Some(placed.screen_bounds),
                });
                let options_json: Vec<serde_json::Value> = fw
                    .options
                    .iter()
                    .map(|opt| {
                        serde_json::json!({
                            "label": opt.label,
                            "selected": opt.selected,
                        })
                    })
                    .collect();
                forms_widgets_debug.push(serde_json::json!({
                    "id": fw.id,
                    "pageIndex": fw.page_index,
                    "annotIndex": fw.annot_index,
                    "name": fw.name,
                    "alternateName": fw.alternate_name,
                    "kind": fw.kind.as_str(),
                    "rectPt": [left, top, right, bottom],
                    "bounds": placed.screen_bounds,
                    "pageBounds": [cb_x + x, cb_y + y, w, h],
                    "value": fw.value,
                    "checked": fw.checked,
                    "controlIndex": fw.control_index,
                    "options": options_json,
                    "readOnly": fw.read_only,
                    "required": fw.required,
                    "hasAppearance": fw.has_appearance,
                }));

                let hover_id = fw.id.clone();
                let click_fw = fw.clone();
                let mut el = div()
                    .id(gpui::SharedString::from(fw.id))
                    .absolute()
                    .left(px(placed.x))
                    .top(px(placed.y))
                    .w(px(placed.w))
                    .h(px(placed.h))
                    .border_1()
                    .border_color(rgb(border_rgb))
                    .bg(rgba(fill_rgba));
                if fw.kind == WidgetKind::Radio {
                    el = el.rounded_full();
                } else {
                    el = el.rounded(px(2.0));
                }
                if form_overlay_interactive {
                    el = el
                        .on_hover(cx.listener(move |this, is_hovered: &bool, _w, cx| {
                            if *is_hovered {
                                this.hovered_form_widget = Some(hover_id.clone());
                            } else if this.hovered_form_widget.as_deref() == Some(hover_id.as_str())
                            {
                                this.hovered_form_widget = None;
                            }
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                cx.stop_propagation();
                                this.activate_form_widget(&click_fw, window, cx);
                            }),
                        );
                    if !fw.read_only {
                        el = el.cursor_pointer();
                    }
                }
                if fw.kind == WidgetKind::Dropdown && placed.w >= 28.0 && placed.h >= 12.0 {
                    el = el.flex().items_center().justify_end().pr(px(4.0)).child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(border_rgb))
                            .child("▾"),
                    );
                } else if fw.kind == WidgetKind::Signature && placed.w >= 48.0 && placed.h >= 14.0 {
                    el = el
                        .flex()
                        .items_end()
                        .justify_end()
                        .px(px(4.0))
                        .pb(px(1.0))
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(rgb(border_rgb))
                                .child("✍"),
                        );
                }
                children.push(el.into_any_element());
            }
            if let Some(drag) = self.insert_image_drag.as_ref()
                && drag.page_index == i
            {
                let natural = self.insert_image.as_ref().and_then(|p| p.natural_size);
                let [left, top, right, bottom] =
                    crate::insert_image::normalized_rect(drag.start, drag.cur, natural);
                let (left, top, right, bottom) = self.rect_to_view(i, left, top, right, bottom);
                children.push(
                    div()
                        .id("insert-image-preview")
                        .absolute()
                        .left(px(x + left * zoom))
                        .top(px(y + top * zoom))
                        .w(px(((right - left) * zoom).max(1.0)))
                        .h(px(((bottom - top) * zoom).max(1.0)))
                        .border_2()
                        .border_color(rgb(palette.accent))
                        .bg(rgba(palette.selection))
                        .into_any_element(),
                );
            }
            if let Some(drag) = self.forms_draw_drag.as_ref()
                && drag.page_index == i
            {
                let [left, top, right, bottom] = drag.rect();
                let (left, top, right, bottom) = self.rect_to_view(i, left, top, right, bottom);
                children.push(
                    div()
                        .id("forms-draw-preview")
                        .absolute()
                        .left(px(x + left * zoom))
                        .top(px(y + top * zoom))
                        .w(px(((right - left) * zoom).max(1.0)))
                        .h(px(((bottom - top) * zoom).max(1.0)))
                        .border_2()
                        .border_color(rgb(palette.accent))
                        .bg(rgba(palette.selection))
                        .into_any_element(),
                );
            }
            if let Some(gesture) = self.draw_gesture.as_ref()
                && gesture.page_index == i
            {
                let [left, top, right, bottom] = gesture.rect();
                let (left, top, right, bottom) = self.rect_to_view(i, left, top, right, bottom);
                children.push(
                    div()
                        .absolute()
                        .left(px(x + left * zoom))
                        .top(px(y + top * zoom))
                        .w(px(((right - left) * zoom).max(1.0)))
                        .h(px(((bottom - top) * zoom).max(1.0)))
                        .border_1()
                        .border_color(rgb(palette.text))
                        .when(
                            self.draw_tool == Some(crate::draw::Tool::Ellipse),
                            |preview| preview.rounded_full(),
                        )
                        .into_any_element(),
                );
            }
            if let Some(tf) = self.type_filter_data.as_ref()
                && !self.type_filter_kinds.is_empty()
                && tf.page_index == i
            {
                for tb in &tf.boxes {
                    let [left, top, right, bottom] = tb.bbox;
                    let (left, top, right, bottom) = self.rect_to_view(i, left, top, right, bottom);
                    let bw = ((right - left) * zoom).max(1.0);
                    let bh = ((bottom - top) * zoom).max(1.0);
                    let bx = div()
                        .absolute()
                        .left(px(x + left * zoom))
                        .top(px(y + top * zoom))
                        .w(px(bw))
                        .h(px(bh));
                    children.push(
                        if tb.shown {
                            bx.border_2()
                                .border_color(rgb(palette.accent))
                                .bg(rgba(0x2563eb22))
                        } else {
                            bx.bg(rgba(if dark { 0x18181bc8 } else { 0xffffffc8 }))
                        }
                        .into_any_element(),
                    );
                }
            }
        }
        crate::debug::set_links_overlay(serde_json::Value::Array(links_overlay));
        let mut text_edit_debug = self.text_edit_debug(text_lines_debug, cx);
        text_edit_debug["outlines"] = serde_json::Value::Array(text_outlines_debug);
        text_edit_debug["sessionFrame"] = serde_json::json!(text_frame_debug);
        text_edit_debug["draftFrame"] = serde_json::json!(text_draft_frame_debug);
        text_edit_debug["savesDeferred"] = serde_json::json!(self.saves_deferred);
        text_edit_debug["saveQueued"] = serde_json::json!(self.save_queued.is_some());
        text_edit_debug["draftFocused"] = serde_json::json!(
            self.text_draft_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        text_edit_debug["viewerFocused"] = serde_json::json!(self.focus.is_focused(window));
        crate::debug::set_text_edit(text_edit_debug);
        crate::debug::set_hovered_link(self.hovered_link.as_deref());
        crate::debug::set_object_selection(object_debug);
        crate::debug::set_forms_view(self.forms_view_debug(
            forms_widgets_debug,
            forms_focused_field.as_deref(),
            page0_rect,
        ));
        let type_filter_debug = if self.type_filter_kinds.is_empty() {
            serde_json::Value::Null
        } else if let Some(tf) = self.type_filter_data.as_ref() {
            let counts: serde_json::Map<String, serde_json::Value> = tf
                .counts
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::json!(v)))
                .collect();
            let boxes: Vec<serde_json::Value> = tf
                .boxes
                .iter()
                .map(|b| {
                    serde_json::json!({
                        "kind": b.kind,
                        "bbox": b.bbox,
                        "shown": b.shown,
                    })
                })
                .collect();
            serde_json::json!({
                "pageIndex": tf.page_index,
                "kinds": self.type_filter_kinds,
                "counts": counts,
                "showCount": tf.show_count,
                "hideCount": tf.hide_count,
                "boxes": boxes,
            })
        } else {
            serde_json::Value::Null
        };
        crate::debug::set_type_filter(type_filter_debug);
        if self.forms_drawing {
            let hint = i18n::t("forms.drawHint");
            a11y::register(Registered {
                id: "forms-draw-hint".into(),
                role: "status",
                name: hint.clone(),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: Some(hint.clone()),
                bounds: None,
            });
            children.push(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(12.))
                    .on_children_prepainted(|bounds, _, _| {
                        if let Some(b) = bounds.first() {
                            a11y::set_bounds("forms-draw-hint", *b);
                        }
                    })
                    .child(
                        div()
                            .id("forms-draw-hint")
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(palette.accent))
                            .bg(rgb(palette.surface))
                            .text_xs()
                            .text_color(rgb(palette.text))
                            .child(hint),
                    )
                    .into_any_element(),
            );
        }
        if let Some(text) = self.message.clone() {
            children.push(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(if self.forms_drawing { 48. } else { 12. }))
                    .text_color(rgb(palette.text))
                    .child(text)
                    .into_any_element(),
            );
        }
        // Chuột trên vùng trang (không gồm thanh tìm kiếm): chọn chữ.
        let content = div()
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child({
                let measured = self.content_bounds.clone();
                canvas(
                    move |bounds, window, _| {
                        let now = Some((
                            bounds.origin.x.as_f32(),
                            bounds.origin.y.as_f32(),
                            bounds.size.width.as_f32(),
                            bounds.size.height.as_f32(),
                        ));
                        if measured.replace(now) != now {
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            .children(children);
        let pages_toggle = cx.listener(|this, _: &MouseDownEvent, _window, cx| {
            if this.sidebar_grid {
                this.clear_thumbnail_state();
            }
            this.sidebar_outline = false;
            this.sidebar_grid = false;
            this.sidebar_scroll_y = 0.0;
            cx.notify();
        });
        let grid_toggle = cx.listener(|this, _: &MouseDownEvent, _window, cx| {
            if !this.sidebar_grid {
                this.clear_thumbnail_state();
                this.sidebar_scroll_y = 0.0;
            }
            this.sidebar_outline = false;
            this.sidebar_grid = true;
            cx.notify();
        });
        let outline_toggle = cx.listener(|this, _: &MouseDownEvent, _window, cx| {
            if this.sidebar_grid {
                this.clear_thumbnail_state();
            }
            this.sidebar_outline = true;
            this.sidebar_grid = false;
            this.sidebar_scroll_y = 0.0;
            cx.notify();
        });
        let surface_sunken = crate::theme::hex(if dark {
            chef_theme::dark::C_SURFACE_SUNKEN
        } else {
            chef_theme::light::C_SURFACE_SUNKEN
        });
        let segmented = div()
            .w_full()
            .mx(px(8.0))
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(rgb(surface_sunken))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .id("sidebar-pages")
                    .flex_1()
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(chef_theme::shared::TEXT_XS))
                    .when(!self.sidebar_outline && !self.sidebar_grid, |d| {
                        d.bg(rgb(palette.surface))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text))
                    })
                    .when(self.sidebar_outline || self.sidebar_grid, |d| {
                        d.text_color(rgb(palette.text_2))
                    })
                    .child(i18n::t("sidebar.thumbnails"))
                    .on_mouse_down(MouseButton::Left, pages_toggle),
            )
            .child(
                div()
                    .id("sidebar-grid")
                    .flex_1()
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(chef_theme::shared::TEXT_XS))
                    .when(self.sidebar_grid, |d| {
                        d.bg(rgb(palette.surface))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text))
                    })
                    .when(!self.sidebar_grid, |d| d.text_color(rgb(palette.text_2)))
                    .child(i18n::t("sidebar.grid"))
                    .on_mouse_down(MouseButton::Left, grid_toggle),
            )
            .child(
                div()
                    .id("sidebar-outline")
                    .flex_1()
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(chef_theme::shared::TEXT_XS))
                    .when(self.sidebar_outline, |d| {
                        d.bg(rgb(palette.surface))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text))
                    })
                    .when(!self.sidebar_outline, |d| d.text_color(rgb(palette.text_2)))
                    .child(i18n::t("sidebar.outline"))
                    .on_mouse_down(MouseButton::Left, outline_toggle),
            )
            .on_children_prepainted(|bounds, _, _| {
                for (id, bounds) in ["sidebar-pages", "sidebar-grid", "sidebar-outline"]
                    .into_iter()
                    .zip(bounds.iter())
                {
                    a11y::set_bounds(id, *bounds);
                }
            });
        let sidebar_header = div()
            .w_full()
            .h(px(SIDEBAR_HEADER_H))
            .flex()
            .flex_row()
            .items_center()
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(segmented);
        for (id, name, checked) in [
            (
                "sidebar-pages",
                i18n::t("sidebar.thumbnails"),
                !self.sidebar_outline && !self.sidebar_grid,
            ),
            ("sidebar-grid", i18n::t("sidebar.grid"), self.sidebar_grid),
            (
                "sidebar-outline",
                i18n::t("sidebar.outline"),
                self.sidebar_outline,
            ),
        ] {
            a11y::register(Registered {
                id: id.into(),
                role: "button",
                name,
                disabled: false,
                focused: false,
                hovered: false,
                checked: Some(if checked { "true" } else { "false" }),
                value: None,
                bounds: None,
            });
        }
        let sidebar_scroll = cx.listener(|this, ev: &ScrollWheelEvent, _window, cx| {
            cx.stop_propagation();
            let delta = ev.delta.pixel_delta(px(LINE_PX)).y.as_f32();
            this.sidebar_scroll_y = (this.sidebar_scroll_y - delta).max(0.0);
            cx.notify();
        });
        let cancel_drag = cx.listener(|this, _: &MouseUpEvent, _window, cx| {
            if this.drag_target.take().is_some() {
                crate::debug::set_sidebar_drag_target(None);
                cx.notify();
            }
        });
        let drop_page = cx.listener(|this, drag: &PageDrag, _window, cx| {
            this.finish_page_drag(drag, cx);
        });
        let organizer_drag_move =
            cx.listener(|this, event: &gpui::DragMoveEvent<PageDrag>, _window, cx| {
                let x = event.event.position.x.as_f32() - event.bounds.origin.x.as_f32();
                let y = event.event.position.y.as_f32() - event.bounds.origin.y.as_f32()
                    + this.sidebar_scroll_y;
                let target = this.page_grid.as_ref().and_then(|grid| grid.page_at(x, y));
                if this.drag_target != target {
                    this.drag_target = target;
                    crate::debug::set_sidebar_drag_target(target);
                    cx.notify();
                }
            });
        let mut sidebar_rows = Vec::new();
        // Các hàng nằm trong khung "sidebar-scroll", vốn đã ở dưới tiêu đề sidebar: tọa độ tính từ 0.
        if self.sidebar_outline {
            let row_height = 28.0;
            let first = (self.sidebar_scroll_y / row_height).floor() as usize;
            let end = ((self.sidebar_scroll_y + sidebar_height) / row_height).ceil() as usize;
            for (index, bookmark) in self
                .bookmarks
                .iter()
                .enumerate()
                .skip(first)
                .take(end.saturating_sub(first))
            {
                let top = index as f32 * row_height - self.sidebar_scroll_y;
                let title = if bookmark.title.is_empty() {
                    "(không có tiêu đề)"
                } else {
                    &bookmark.title
                };
                let mut row = div()
                    .id(format!("bookmark-{index}"))
                    .absolute()
                    .left(px(0.0))
                    .top(px(top))
                    .w_full()
                    .h(px(row_height))
                    .px(px(8.0 + bookmark.depth.min(8) as f32 * 10.0))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_color(rgb(if bookmark.page_index.is_some() {
                        palette.text
                    } else {
                        palette.text_2
                    }))
                    .child(title.to_string());
                if let Some(page_index) = bookmark.page_index {
                    let navigate = cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                        this.go_to_page(page_index);
                        cx.notify();
                    });
                    row = row
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, navigate);
                }
                sidebar_rows.push(row.into_any_element());
            }
        } else {
            for &(page_index, left, cell_top, cell_width, cell_height) in &visible_thumbnail_cells {
                let top = cell_top - self.sidebar_scroll_y;
                let tile_width = if self.sidebar_grid {
                    ORGANIZER_CARD_WIDTH
                } else {
                    SIDEBAR_WIDTH
                };
                let tile_left = if self.sidebar_grid {
                    left + (cell_width - tile_width).max(0.0) / 2.0
                } else {
                    left
                };
                let is_selected = self.page_selection.contains(page_index);
                let frame_border = if is_selected {
                    rgb(palette.accent)
                } else {
                    rgb(palette.border)
                };
                let organizer_thumb_height = (cell_height - 40.0).max(1.0);
                let child = match self.thumbnail_cache.get(&page_index).cloned() {
                    Some(image) => {
                        let (image_width, image_height) = if self.sidebar_grid {
                            (ORGANIZER_THUMB_WIDTH, organizer_thumb_height)
                        } else {
                            (cell_width, cell_height)
                        };
                        let el = img(image)
                            .w(px(image_width))
                            .h(px(image_height))
                            .flex_none()
                            .rounded(px(2.0));
                        if is_selected {
                            el.border_2().border_color(frame_border)
                        } else if self.sidebar_grid {
                            el.border_1().border_color(rgba(0x00000000))
                        } else {
                            el.border_1().border_color(frame_border)
                        }
                        .into_any_element()
                    }
                    None => {
                        let el = div()
                            .relative()
                            .w(px(if self.sidebar_grid {
                                ORGANIZER_THUMB_WIDTH
                            } else {
                                cell_width
                            }))
                            .h(px(if self.sidebar_grid {
                                organizer_thumb_height
                            } else {
                                cell_height
                            }))
                            .flex_none()
                            .rounded(px(2.0))
                            .overflow_hidden()
                            .border_color(if self.sidebar_grid && !is_selected {
                                rgba(0x00000000)
                            } else {
                                frame_border
                            })
                            .child(
                                ThumbnailShimmer::new(
                                    format!("thumbnail-shimmer-{page_index}"),
                                    if self.sidebar_grid {
                                        ORGANIZER_THUMB_WIDTH
                                    } else {
                                        cell_width
                                    },
                                    if self.sidebar_grid {
                                        organizer_thumb_height
                                    } else {
                                        cell_height
                                    },
                                )
                                .reduced_motion(chef_ui::motion::reduced()),
                            );
                        if is_selected {
                            el.border_2()
                        } else {
                            el.border_1()
                        }
                        .into_any_element()
                    }
                };
                let select_or_go = cx.listener(move |this, ev: &gpui::ClickEvent, _window, cx| {
                    let modifiers = ev.modifiers();
                    let mods = ClickModifiers {
                        shift: modifiers.shift,
                        toggle: modifiers.control || modifiers.platform,
                    };
                    this.page_selection = this.page_selection.click_select(page_index, mods);
                    if !mods.shift && !mods.toggle {
                        if this.sidebar_grid && ev.click_count() >= 2 {
                            this.sidebar_grid = false;
                            this.clear_thumbnail_state();
                            this.goto_after_layout = Some(page_index);
                        } else {
                            this.go_to_page(page_index);
                        }
                    }
                    cx.notify();
                });
                let context_click = cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.open_page_context(
                        page_index,
                        ev.position.x.as_f32(),
                        ev.position.y.as_f32(),
                        window,
                        cx,
                    );
                });
                let control_id = format!("thumbnail-{}", page_index + 1);
                a11y::register(Registered {
                    id: control_id.clone(),
                    role: "button",
                    name: format!("{} {}", i18n::t("sidebar.thumbnails"), page_index + 1),
                    disabled: false,
                    focused: false,
                    hovered: false,
                    checked: Some(if is_selected { "true" } else { "false" }),
                    value: None,
                    bounds: None,
                });
                let mut tile = div()
                    .id(control_id.clone())
                    .absolute()
                    .left(px(tile_left))
                    .top(px(top))
                    .w(px(tile_width))
                    .h(px(cell_height))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(child)
                    .on_click(select_or_go)
                    .on_mouse_down(MouseButton::Right, context_click);
                if self.sidebar_grid {
                    tile = tile
                        .gap(px(6.0))
                        .pt(px(8.0))
                        .pb(px(6.0))
                        .border_1()
                        .border_color(if is_selected {
                            frame_border
                        } else {
                            rgba(0x00000000)
                        })
                        .child(
                            div()
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .text_size(px(chef_theme::shared::TEXT_SM))
                                .text_color(rgb(if is_selected {
                                    palette.accent
                                } else {
                                    palette.text_2
                                }))
                                .child((page_index + 1).to_string()),
                        );
                    if !is_selected {
                        tile = tile.hover(|style| style.bg(rgba(organizer_hover)));
                    }
                }
                if self.sidebar_grid
                    && !self.document_signed
                    && !self.edit_blocked
                    && !self.operation_pending
                    && !self.tab_closing
                {
                    let drag_pages = if is_selected {
                        self.page_selection.selected().to_vec()
                    } else {
                        vec![page_index]
                    };
                    tile = tile
                        .cursor_move()
                        .on_drag(PageDrag { pages: drag_pages }, |_, _, _, cx| {
                            cx.new(|_| gpui::Empty)
                        })
                }
                if self.drag_target == Some(page_index) {
                    tile = tile.border_2().border_color(rgb(palette.accent));
                }
                if is_selected {
                    tile = tile.bg(rgba(palette.selection));
                }
                sidebar_rows.push(
                    div()
                        .when(!self.sidebar_grid, |el| el.flex_none())
                        .child(tile)
                        .on_children_prepainted(move |bounds, _, _| {
                            if let Some(bounds) = bounds.first() {
                                a11y::set_bounds(&control_id, *bounds);
                            }
                        })
                        .into_any_element(),
                );
            }
        }
        if self.sidebar_outline && self.bookmarks.is_empty() {
            sidebar_rows.push(
                div()
                    .absolute()
                    .top(px(0.0))
                    .w_full()
                    .px(px(8.0))
                    .py(px(8.0))
                    .text_color(rgb(palette.text_2))
                    .child(i18n::t("sidebar.noOutlineText"))
                    .into_any_element(),
            );
        }
        let props_column = ((self.object_mode || self.text_edit.active) && self.doc.is_some())
            .then(|| self.props_column(window, cx, dark));
        if props_column.is_none() {
            crate::debug::set_object_panel(serde_json::Value::Null);
        }
        let body = if self.sidebar_grid {
            a11y::register(Registered {
                id: "page-organizer-grid".into(),
                role: "group",
                name: i18n::t("sidebar.grid"),
                disabled: false,
                focused: false,
                hovered: false,
                checked: None,
                value: None,
                bounds: None,
            });
            let organizer = div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .bg(rgb(palette.canvas))
                .on_scroll_wheel(sidebar_scroll)
                .on_mouse_up_out(MouseButton::Left, cancel_drag)
                .on_drag_move(organizer_drag_move)
                .on_drop(drop_page)
                .child(canvas(|_, _, _| {}, |_, _, _, _| {}).absolute().size_full())
                .children(sidebar_rows)
                .on_children_prepainted(|bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        a11y::set_bounds("page-organizer-grid", *bounds);
                    }
                })
                .id("page-organizer-grid");
            div()
                .w_full()
                .flex_1()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(sidebar_header)
                .child(organizer)
                .into_any_element()
        } else {
            let sidebar = div()
                .id("document-sidebar")
                .w(px(SIDEBAR_WIDTH))
                .h_full()
                .flex_none()
                .flex()
                .flex_col()
                .overflow_hidden()
                .bg(rgb(palette.canvas))
                .border_r_1()
                .border_color(rgb(palette.border))
                .child(sidebar_header)
                .child(
                    div()
                        .id("sidebar-scroll")
                        .relative()
                        .flex_1()
                        .overflow_hidden()
                        .on_scroll_wheel(sidebar_scroll)
                        .on_mouse_up_out(MouseButton::Left, cancel_drag)
                        .on_drop(drop_page)
                        .children(sidebar_rows),
                );
            div()
                .w_full()
                .flex_1()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(sidebar)
                .child(content)
                .children(props_column)
                .into_any_element()
        };
        // Thanh dưới: điều hướng trang, đọc ban đêm và lớp chữ của tài liệu.
        let current_page = visible.first().copied().unwrap_or(0);
        let footer = div()
            .w_full()
            .h(px(FOOTER_H))
            .px(px(12.))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .bg(rgb(palette.surface))
            .text_color(rgb(palette.text_2))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("footer-prev-page")
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.canvas)))
                            .child(
                                svg()
                                    .path("icons/chevron-left.svg")
                                    .size(px(13.))
                                    .text_color(rgb(if current_page > 0 {
                                        palette.text
                                    } else {
                                        palette.text_2
                                    })),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                                    this.go_page(-1);
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(4.))
                            .text_size(px(chef_theme::shared::TEXT_XS))
                            .text_color(rgb(palette.text))
                            .child(format!("Trang {} / {}", current_page + 1, page_count)),
                    )
                    .child(
                        div()
                            .id("footer-next-page")
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.canvas)))
                            .child(
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(13.))
                                    .text_color(rgb(if current_page + 1 < page_count {
                                        palette.text
                                    } else {
                                        palette.text_2
                                    })),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                                    this.go_page(1);
                                    cx.notify();
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("night-toggle")
                            .h(px(22.))
                            .px(px(6.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .text_size(px(chef_theme::shared::TEXT_XS))
                            .text_color(rgb(if self.night {
                                palette.accent
                            } else {
                                palette.text_2
                            }))
                            .child(
                                svg()
                                    .path(if self.night {
                                        "icons/sun.svg"
                                    } else {
                                        "icons/moon.svg"
                                    })
                                    .size(px(12.))
                                    .text_color(rgb(if self.night {
                                        palette.accent
                                    } else {
                                        palette.text_2
                                    })),
                            )
                            .child(if self.night {
                                "Tắt đọc ban đêm"
                            } else {
                                "Đọc ban đêm"
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                                    this.toggle_night();
                                    cx.notify();
                                }),
                            ),
                    )
                    .children(
                        crate::edit_mode::status_key(self.text_edit.active).map(|key| {
                            let label = i18n::t(key);
                            a11y::register(Registered {
                                id: crate::edit_mode::STATUS_ID.into(),
                                role: "status",
                                name: label.clone(),
                                disabled: false,
                                focused: false,
                                hovered: false,
                                checked: None,
                                value: None,
                                bounds: None,
                            });
                            div()
                                .id(crate::edit_mode::STATUS_ID)
                                .px(px(6.))
                                .rounded(px(4.))
                                .bg(rgb(palette.accent))
                                .text_color(rgb(palette.surface))
                                .text_size(px(chef_theme::shared::TEXT_XS))
                                .child(label)
                        }),
                    )
                    .when(self.kind.is_some(), |row| {
                        row.child(div().w(px(1.)).h(px(12.)).bg(rgb(palette.border)))
                            .child(
                                div()
                                    .text_size(px(chef_theme::shared::TEXT_XS))
                                    .text_color(rgb(palette.text_2))
                                    .child(self.kind.map_or("", |k| k.label())),
                            )
                    }),
            );
        let format_row = self
            .text_edit
            .active
            .then(|| self.format_row(window, cx, dark));
        // Bộ nhận chữ của viewer khi công cụ Thêm văn bản bật (xem `EntityInputHandler for Viewer`).
        let draft_input_bridge = (self.text_edit.adding_text || self.text_edit.draft.is_some())
            .then(|| {
                let focus = self.focus.clone();
                let entity = cx.entity();
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            gpui::ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .size(px(1.0))
            });
        if format_row.is_none() {
            crate::debug::set_format_row(serde_json::Value::Null);
        }
        root.child(toolbar)
            .children(source_banner)
            .children(format_row)
            .children(draft_input_bridge)
            .child(body)
            .child(footer)
            .children(props_dialog)
            .children(process_dialog)
            .children(password_dialog)
            .children(bookmark_dialog)
            .children(notes_dialog)
            .children(links_dialog)
            .children(layers_dialog)
            .children(image_adjust_dialog)
            .children(forms_dialog)
            .children(page_context.map(|menu| {
                // Menu bọc phần tử trong luồng; neo vào góc root để `at(x, y)` tính từ root.
                div().absolute().top(px(0.0)).left(px(0.0)).child(menu)
            }))
            .children(toolbar_more.map(|menu| {
                // Menu bọc phần tử trong luồng; neo vào góc root để `at(x, y)` tính từ root.
                div().absolute().top(px(0.0)).left(px(0.0)).child(menu)
            }))
            .children(draw_popover)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(doc) = self.doc.take() {
            self.close_render_doc(doc);
        }
    }
}

#[cfg(test)]
mod zoom_rotation_tests {
    use super::*;

    #[test]
    fn invalid_params_rpc_error_maps_to_the_vietnamese_ui_message() {
        struct RestoreLanguage(i18n::Lang);
        impl Drop for RestoreLanguage {
            fn drop(&mut self) {
                i18n::set_language(self.0);
            }
        }

        let restore = RestoreLanguage(i18n::language());
        i18n::set_language(i18n::Lang::Vi);
        let error = CallError::Rpc(serde_json::json!({
            "code": -32602,
            "message": "Invalid params",
            "data": { "kind": "INVALID_PARAMS" }
        }));

        assert_eq!(
            call_error_text(error),
            "Thiết lập chưa hợp lệ.",
            "viewer must show the localized invalid-parameters message"
        );
        drop(restore);
    }

    #[test]
    fn view_rotation_maps_text_points_and_rectangles_consistently() {
        let (w, h) = (600.0, 800.0);
        for rotation in 0..4 {
            let (x, y) = match rotation {
                1 => (h - 120.0, 40.0),
                2 => (w - 40.0, h - 120.0),
                3 => (120.0, w - 40.0),
                _ => (40.0, 120.0),
            };
            assert_eq!(display_to_pdf(x, y, w, h, rotation), (40.0, 120.0));
            let rect = pdf_rect_to_view(20.0, 30.0, 80.0, 100.0, w, h, rotation);
            assert!(rect.0 < rect.2 && rect.1 < rect.3);
            let (rw, rh) = oriented_sizes(&[(w, h)], rotation)[0];
            let corners = [
                (rect.0, rect.1),
                (rect.2, rect.1),
                (rect.0, rect.3),
                (rect.2, rect.3),
            ];
            assert!(
                corners
                    .iter()
                    .all(|(x, y)| *x >= 0.0 && *y >= 0.0 && *x <= rw && *y <= rh)
            );
            for (x, y) in [(rect.0, rect.1), (rect.2, rect.3)] {
                let (px, py) = display_to_pdf(x, y, w, h, rotation);
                let (l, t, r, b) = pdf_rect_to_view(px, py, px, py, w, h, rotation);
                assert!(
                    (l - x).abs() < 1e-4
                        && (t - y).abs() < 1e-4
                        && (r - x).abs() < 1e-4
                        && (b - y).abs() < 1e-4
                );
            }
        }
    }

    #[test]
    fn fit_page_from_mid_page_anchors_center_page_and_resize_keeps_group() {
        let sizes = vec![(600.0, 800.0); 8];
        let mut spread = SpreadLayout::new(sizes, PageMode::Continuous, 24.0, 24.0, 1.0);
        let selected = 4;
        let top = spread.page_scroll(selected).unwrap();
        let scroll = top + 200.0;
        assert_eq!(
            fit_anchor_page(&spread, scroll, 400.0, 900.0),
            Some(selected)
        );
        let fit = spread.fit_page_zoom(selected, 900.0, 400.0, 24.0);
        spread.set_zoom(fit);
        assert_eq!(
            fit_anchor_page(&spread, spread.page_scroll(selected).unwrap(), 400.0, 500.0),
            Some(selected)
        );
        let resized = spread.fit_page_zoom(selected, 500.0, 300.0, 24.0);
        spread.set_zoom(resized);
        let restored = spread.page_scroll(selected).unwrap();
        assert_eq!(
            fit_anchor_page(&spread, restored, 300.0, 500.0),
            Some(selected)
        );
    }
}
