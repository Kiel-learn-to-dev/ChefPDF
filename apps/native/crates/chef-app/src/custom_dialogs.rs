//! Hộp thoại viết tay của M5 và M6 (nhóm "S+" và "H" trong `docs/DIALOG_CLASSIFICATION_RUST.md`).
//!
//! Mỗi hộp thoại là một dòng trong [`CUSTOM`]. Có hai cách mở:
//! - `overrides` khác rỗng: hộp thoại thay cho hộp thoại sinh từ schema của các operation đó. Lệnh
//!   trong bảng lệnh vẫn là `Op(index)`; khi mở, viewer hỏi [`override_for`] trước. Nếu module trả
//!   `None` thì viewer rơi về `OpDialog` như cũ.
//! - `command` là `true`: hộp thoại có lệnh riêng (`CommandAction::Custom(index)`), mã lệnh là `id`.
//!
//! Mỗi module chỉ cần một hàm `open` cùng chữ ký với [`OpenFn`]; nó tạo entity, đăng ký nghe
//! [`ProcessEvent`] bằng [`subscribe`] và trả `(view, subscription)`.

use gpui::{
    AnyView, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Subscription, Window,
};

use crate::process::{ProcessContext, ProcessEvent};
use crate::viewer::Viewer;

/// Mọi hộp thoại viết tay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Custom {
    // M5b
    Scan,
    Compress,
    Color,
    PdfToImages,
    ImagesToPdf,
    // M5c
    Watermark,
    HeaderFooter,
    PageNumbers,
    Bates,
    QrBarcode,
    Letterhead,
    OverlayManager,
    Stamp,
    Seam,
    Initials,
    WatermarkRemove,
    BackgroundRemove,
    // M5d
    Security,
    Properties,
    Inspect,
    Preflight,
    Redact,
    // M5e
    DocumentExport,
    LayoutReview,
    DocTools,
    FindReplace,
    EditParagraph,
    // M8
    PageAdjust,
    Deskew,
    Dewarp,
    Perspective,
    Erase,
    Stains,
    Toc,
    // M5f
    Workflow,
    Watch,
    BatchExport,
    Rename,
    // M6
    Certs,
    TokenWizard,
    SigLibrary,
    SignTemplates,
    SignDoc,
    BatchSign,
    VerifyPanel,
    Trust,
    VerifyBatch,
}

/// Hàm mở một hộp thoại. `None`: không mở được (viewer rơi về hộp thoại schema nếu có).
pub type OpenFn = fn(
    Custom,
    ProcessContext,
    FocusHandle,
    &mut Window,
    &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)>;

/// Đặc tả một hộp thoại viết tay.
#[derive(Clone, Copy)]
pub struct CustomSpec {
    pub kind: Custom,
    /// Mã lệnh (khi `command`), ví dụ "workflow.editor".
    pub id: &'static str,
    /// Khóa i18n của tiêu đề lệnh.
    pub title_key: &'static str,
    /// Nhóm trong bảng lệnh (`palette.group.<group>`).
    pub group: &'static str,
    pub keywords: &'static [&'static str],
    /// Cần tài liệu đang mở.
    pub needs_document: bool,
    /// Đổi tài liệu (bị chặn khi tài liệu đã ký số).
    pub edits_document: bool,
    /// Mã operation trong `op_dialog::OPS` mà hộp thoại này thay thế.
    pub overrides: &'static [&'static str],
    /// Có lệnh riêng trong bảng lệnh.
    pub command: bool,
    pub open: OpenFn,
}

#[allow(clippy::too_many_arguments)]
const fn spec(
    kind: Custom,
    id: &'static str,
    title_key: &'static str,
    group: &'static str,
    keywords: &'static [&'static str],
    (needs_document, edits_document): (bool, bool),
    overrides: &'static [&'static str],
    command: bool,
    open: OpenFn,
) -> CustomSpec {
    CustomSpec {
        kind,
        id,
        title_key,
        group,
        keywords,
        needs_document,
        edits_document,
        overrides,
        command,
        open,
    }
}

use Custom as C;

/// (cần tài liệu, đổi tài liệu)
const DOC_EDIT: (bool, bool) = (true, true);
const DOC_READ: (bool, bool) = (true, false);
const NO_DOC: (bool, bool) = (false, false);

pub static CUSTOM: &[CustomSpec] = &[
    // M5b
    spec(
        C::Scan,
        "dlg.scan",
        "scan.title",
        "file",
        &["scan", "ban scan", "rasterize"],
        DOC_EDIT,
        &["scan.rasterize"],
        false,
        crate::scan_dialog::open,
    ),
    spec(
        C::Compress,
        "dlg.compress",
        "compress.title",
        "file",
        &["compress", "nen"],
        DOC_EDIT,
        &["compress.pdf"],
        false,
        crate::compress_dialog::open,
    ),
    spec(
        C::Color,
        "dlg.color",
        "opDialog.color_convert.title",
        "file",
        &["color", "mau", "grayscale"],
        DOC_EDIT,
        &["color.convert"],
        false,
        crate::convert_dialogs::open,
    ),
    spec(
        C::PdfToImages,
        "dlg.pdfToImages",
        "convert.pdfTitle",
        "file",
        &["pdf to image"],
        DOC_READ,
        &["convert.pdfToImages"],
        false,
        crate::convert_dialogs::open,
    ),
    spec(
        C::ImagesToPdf,
        "dlg.imagesToPdf",
        "convert.imagesTitle",
        "file",
        &["image to pdf"],
        NO_DOC,
        &["convert.imagesToPdf"],
        false,
        crate::convert_dialogs::open,
    ),
    // M5c
    spec(
        C::Watermark,
        "dlg.watermark",
        "opDialog.overlay_watermark.title",
        "tools",
        &["watermark"],
        DOC_EDIT,
        &["overlay.watermark"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::HeaderFooter,
        "dlg.headerFooter",
        "opDialog.overlay_headerFooter.title",
        "tools",
        &["header", "footer", "dau trang", "chan trang"],
        DOC_EDIT,
        &["overlay.headerFooter"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::PageNumbers,
        "dlg.pageNumbers",
        "opDialog.overlay_pageNumbers.title",
        "tools",
        &["page number", "danh so trang"],
        DOC_EDIT,
        &["overlay.pageNumbers"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::Bates,
        "dlg.bates",
        "overlay.bates.title",
        "tools",
        &["bates", "danh so bates"],
        DOC_EDIT,
        &["overlay.bates"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::QrBarcode,
        "dlg.qrBarcode",
        "opDialog.overlay_qrCode.title",
        "tools",
        &["qr", "barcode", "ma vach"],
        DOC_EDIT,
        &["overlay.qrCode", "overlay.barcode"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::Letterhead,
        "dlg.letterhead",
        "overlay.letterhead.title",
        "tools",
        &["letterhead", "giay tieu de"],
        DOC_EDIT,
        &["overlay.letterhead"],
        false,
        crate::overlay_dialogs::open,
    ),
    spec(
        C::OverlayManager,
        "dlg.overlayManager",
        "overlay.manager.title",
        "tools",
        &["quan ly dau", "go dau"],
        DOC_EDIT,
        &["overlay.remove"],
        false,
        crate::overlay_manager::open,
    ),
    spec(
        C::Stamp,
        "dlg.stamp",
        "stamp.title",
        "tools",
        &["stamp", "con dau"],
        DOC_EDIT,
        &["stamp.text", "stamp.image"],
        false,
        crate::stamp_dialogs::open,
    ),
    spec(
        C::Seam,
        "dlg.seam",
        "seam.title",
        "tools",
        &["seam", "giap lai"],
        DOC_EDIT,
        &["stamp.seam"],
        false,
        crate::stamp_dialogs::open,
    ),
    spec(
        C::Initials,
        "stamp.initials",
        "initials.title",
        "tools",
        &["initials", "ky nhay", "chu ky nhay"],
        DOC_EDIT,
        &[],
        true,
        crate::initials::open,
    ),
    spec(
        C::WatermarkRemove,
        "dlg.watermarkRemove",
        "cleanup.wm.title",
        "tools",
        &["go watermark"],
        DOC_EDIT,
        &["watermark.remove", "watermark.detect"],
        false,
        crate::cleanup_dialogs::open,
    ),
    spec(
        C::BackgroundRemove,
        "dlg.backgroundRemove",
        "cleanup.background.title",
        "tools",
        &["go nen", "background"],
        DOC_EDIT,
        &["background.remove"],
        false,
        crate::cleanup_dialogs::open,
    ),
    // M5d
    spec(
        C::Security,
        "dlg.security",
        "security.title",
        "tools",
        &["password", "mat khau"],
        DOC_EDIT,
        &["security.encrypt", "security.decrypt"],
        false,
        crate::security_dialogs::open,
    ),
    spec(
        C::Properties,
        "dlg.properties",
        "properties.title",
        "file",
        &["metadata", "thuoc tinh"],
        DOC_EDIT,
        &["doc.setMetadata"],
        false,
        crate::security_dialogs::open,
    ),
    spec(
        C::Inspect,
        "dlg.inspect",
        "inspect.title",
        "tools",
        &["soi file", "hidden data"],
        DOC_READ,
        &["inspect.hiddenData", "inspect.removeHidden"],
        false,
        crate::inspect_dialogs::open,
    ),
    spec(
        C::Preflight,
        "dlg.preflight",
        "preflight.title",
        "tools",
        &["preflight", "kiem tra truoc khi gui"],
        DOC_READ,
        &["preflight.check"],
        false,
        crate::preflight_dialogs::open,
    ),
    spec(
        C::Redact,
        "dlg.redact",
        "redact.title",
        "tools",
        &["redact", "che thong tin", "boi den"],
        DOC_EDIT,
        &["redact.apply", "redact.find"],
        false,
        crate::redact_dialogs::open,
    ),
    // M5e
    spec(
        C::DocumentExport,
        "dlg.documentExport",
        "documentExport.title",
        "tools",
        &["export", "word", "excel", "ra tai lieu"],
        DOC_READ,
        &["export.document"],
        false,
        crate::document_export::open,
    ),
    spec(
        C::LayoutReview,
        "dlg.layoutReview",
        "layoutReview.title",
        "tools",
        &["layout", "bo cuc", "kiem tra bo cuc"],
        DOC_READ,
        &["layout.analyze"],
        true,
        crate::review_view::open,
    ),
    spec(
        C::DocTools,
        "dlg.docTools",
        "docTools.title",
        "file",
        &["extract images", "trich anh", "dinh kem"],
        DOC_READ,
        &[
            "doc.extractImages",
            "doc.extractText",
            "doc.attachments.add",
            "doc.attachments.extract",
        ],
        false,
        crate::doc_tools_dialogs::open,
    ),
    spec(
        C::FindReplace,
        "dlg.findReplace",
        "findReplace.title",
        "edit",
        &["find replace", "tim thay"],
        DOC_EDIT,
        &["text.findReplace"],
        false,
        crate::find_replace_dialog::open,
    ),
    spec(
        C::PageAdjust,
        "dlg.pageAdjust",
        "pageimg.adjust.title",
        "pages",
        &[
            "chinh anh trang",
            "adjust",
            "levels",
            "curves",
            "dao mau",
            "dpi",
            "lam trang",
        ],
        DOC_EDIT,
        &["pageimg.enhance"],
        false,
        crate::page_adjust_dialog::open,
    ),
    spec(
        C::Deskew,
        "dlg.deskew",
        "pageimg.deskew.title",
        "pages",
        &["chinh nghieng", "deskew", "xoay thang", "straighten"],
        DOC_EDIT,
        &["pageimg.deskew"],
        false,
        crate::deskew_dialog::open,
    ),
    spec(
        C::Dewarp,
        "dlg.dewarp",
        "pageimg.dewarp.title",
        "pages",
        &[
            "lam phang trang cong",
            "dewarp",
            "trang cong",
            "do dong chu",
        ],
        DOC_EDIT,
        &["pageimg.dewarp"],
        false,
        crate::dewarp_dialog::open,
    ),
    spec(
        C::Perspective,
        "dlg.perspective",
        "pageimg.perspective.title",
        "pages",
        &[
            "nan phoi canh",
            "perspective",
            "bon goc",
            "chup xien",
            "cat trang anh",
        ],
        DOC_EDIT,
        &[],
        true,
        crate::perspective_dialog::open,
    ),
    spec(
        C::Erase,
        "dlg.erase",
        "pageimg.erase.title",
        "pages",
        &[
            "tay vung",
            "erase",
            "xoa vung",
            "to mau giay",
            "co tay",
            "xoa vet mau",
        ],
        DOC_EDIT,
        &[],
        true,
        crate::erase_dialog::open,
    ),
    spec(
        C::Stains,
        "dlg.removeStains",
        "pageimg.erase.toolStain",
        "pages",
        &["xoa vet mau", "stain", "but da quang", "ong hut"],
        DOC_EDIT,
        &["pageimg.removeStains"],
        false,
        crate::erase_dialog::open,
    ),
    spec(
        C::EditParagraph,
        "dlg.editParagraph",
        "paraEdit.title",
        "edit",
        &["sua doan", "edit paragraph", "doan van ban"],
        DOC_EDIT,
        &[],
        true,
        crate::paragraph_dialog::open,
    ),
    spec(
        C::Toc,
        "dlg.toc",
        "toc.title",
        "pages",
        &["toc", "muc luc"],
        DOC_EDIT,
        &["toc.insertPage", "toc.preview", "bookmarks.fromPages"],
        false,
        crate::doc_tools_dialogs::open,
    ),
    // M5f
    spec(
        C::Workflow,
        "workflow.editor",
        "workflow.title",
        "tools",
        &["workflow", "quy trinh"],
        NO_DOC,
        &["workflow.run", "workflow.validate"],
        true,
        crate::workflow_editor::open,
    ),
    spec(
        C::Watch,
        "workflow.watch",
        "watch.title",
        "tools",
        &["watch", "thu muc tu dong"],
        NO_DOC,
        &["watch.scan"],
        true,
        crate::watch_dialog::open,
    ),
    spec(
        C::BatchExport,
        "workflow.batchExport",
        "documentExport.batchTitle",
        "tools",
        &["batch", "hang loat", "ra hang loat"],
        NO_DOC,
        &["export.batch", "batch.run"],
        true,
        crate::workflow_editor::open,
    ),
    spec(
        C::Rename,
        "workflow.rename",
        "rename.title",
        "tools",
        &["rename", "doi ten"],
        NO_DOC,
        &["naming.apply", "naming.preview"],
        true,
        crate::workflow_editor::open,
    ),
    // M6
    spec(
        C::Certs,
        "sign.certs",
        "certs.title",
        "tools",
        &["chung thu", "certificate", "token", "pfx"],
        NO_DOC,
        &[
            "sign.listTokens",
            "sign.listStoreCertificates",
            "sign.certInfo",
        ],
        true,
        crate::cert_manager::open,
    ),
    spec(
        C::TokenWizard,
        "sign.tokenWizard",
        "diag.title",
        "tools",
        &["chan doan token", "driver"],
        NO_DOC,
        &["sign.diagnoseToken", "sign.driverScan"],
        true,
        crate::diagnose::open,
    ),
    spec(
        C::SigLibrary,
        "sign.library",
        "lib.title",
        "tools",
        &["thu vien chu ky", "anh chu ky"],
        NO_DOC,
        &[],
        true,
        crate::sig_library_dialog::open,
    ),
    spec(
        C::SignTemplates,
        "sign.templates",
        "tpl.title",
        "tools",
        &["mau chu ky", "studio"],
        NO_DOC,
        &[],
        true,
        crate::template_studio::open,
    ),
    // Ký thêm chữ ký là cập nhật gia tăng nên vẫn được phép trên tài liệu đã ký (chỉ ẩn phần chứng nhận).
    spec(
        C::SignDoc,
        "sign.doc",
        "sign.doc.title",
        "tools",
        &["ky so", "sign"],
        DOC_READ,
        &[],
        true,
        crate::sign_dialogs::open,
    ),
    spec(
        C::BatchSign,
        "sign.batch",
        "signBatch.title",
        "tools",
        &["ky hang loat", "batch sign"],
        NO_DOC,
        &[],
        true,
        crate::sign_batch_dialog::open,
    ),
    spec(
        C::VerifyPanel,
        "dlg.verifyPanel",
        "opDialog.sign_verify.title",
        "tools",
        &["kiem tra chu ky", "verify"],
        DOC_READ,
        &["sign.verify"],
        false,
        crate::verify_dialogs::open,
    ),
    spec(
        C::Trust,
        "sign.trust",
        "sig.trust.title",
        "tools",
        &["kho tin cay", "trust"],
        NO_DOC,
        &["sign.trustList", "sign.trustAdd", "sign.trustRemove"],
        true,
        crate::verify_dialogs::open,
    ),
    spec(
        C::VerifyBatch,
        "dlg.verifyBatch",
        "verifyBatch.title",
        "tools",
        &["kiem tra hang loat"],
        NO_DOC,
        &["sign.verifyBatch", "sign.verifyFile"],
        false,
        crate::verify_dialogs::open,
    ),
];

/// Hộp thoại viết tay thay cho operation `op_spec_id` (mã trong `op_dialog::OPS`), nếu có.
pub fn override_for(op_spec_id: &str) -> Option<&'static CustomSpec> {
    CUSTOM.iter().find(|s| s.overrides.contains(&op_spec_id))
}

/// Đặc tả của một loại hộp thoại.
// Dùng khi có hộp thoại `command` đầu tiên (lệnh riêng trong bảng lệnh).
#[allow(dead_code)]
pub fn spec_of(kind: Custom) -> &'static CustomSpec {
    CUSTOM
        .iter()
        .find(|s| s.kind == kind)
        .expect("mọi Custom đều có trong CUSTOM")
}

/// Đăng ký viewer nghe [`ProcessEvent`] của một hộp thoại (đóng, mở file, chạy revision).
pub fn subscribe<T: EventEmitter<ProcessEvent>>(
    entity: &Entity<T>,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Subscription {
    cx.subscribe_in(entity, window, Viewer::on_process_event::<T>)
}

/// Tạo entity bằng `build`, nối sự kiện và trả cặp `(view, subscription)` cho viewer.
pub fn mount<T: EventEmitter<ProcessEvent> + gpui::Render>(
    window: &mut Window,
    cx: &mut Context<Viewer>,
    build: impl FnOnce(&mut Context<T>) -> T,
) -> Option<(AnyView, Subscription)> {
    let entity = cx.new(build);
    let sub = subscribe(&entity, window, cx);
    Some((entity.into(), sub))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_ids_are_unique() {
        let mut kinds = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for s in CUSTOM {
            assert!(kinds.insert(s.kind), "trùng {:?}", s.kind);
            assert!(ids.insert(s.id), "trùng {}", s.id);
            assert!(
                s.command || !s.overrides.is_empty(),
                "{} không mở được",
                s.id
            );
        }
    }

    #[test]
    fn overrides_name_real_schema_ops() {
        for s in CUSTOM {
            for op in s.overrides {
                assert!(
                    crate::op_dialog::OPS.iter().any(|o| o.id == *op),
                    "{} thay {op} không có trong OPS",
                    s.id
                );
            }
        }
    }
}
