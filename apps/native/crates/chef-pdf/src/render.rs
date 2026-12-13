//! Luồng render: sở hữu Pdfium và mọi tài liệu đang mở (TASKS_RUST R1.29).
//!
//! UI gửi `Job` qua `RenderHandle`, mỗi job có `id` duy nhất và một kênh trả lời riêng.
//! Kết quả ảnh là BGRA từ trên xuống, đúng định dạng RenderImage của gpui (xem assets.rs).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use pdfium_render::prelude::{PdfDocument, PdfRenderConfig, PdfiumError, PdfiumInternalError};

/// Mã lỗi khi file cần mật khẩu mà chưa có (R2.26). Viewer nhận mã này để hỏi mật khẩu.
pub const PASSWORD_REQUIRED: &str = "PASSWORD_REQUIRED";
/// Mã lỗi khi mật khẩu đã nhập không đúng (R2.26).
pub const PASSWORD_WRONG: &str = "PASSWORD_WRONG";

use crate::bind;
use crate::form_fill::{
    DocFormInfo, FormEnvCounters, FormEnvStats, PageWidgets, TrackedDoc, configure_render,
    inspect_document, read_page_widgets,
};
use crate::text::PageText;

/// Ảnh một trang, BGRA, từ trên xuống. `bgra.len() == width * height * 4`.
#[derive(Debug, Clone, PartialEq)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Flat PDF outline entry. Unsupported or remote bookmark destinations remain visible with no
/// page index so the UI can show them without attempting an invalid navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub page_index: Option<usize>,
    pub depth: usize,
}

/// Kết quả trả về kèm id của yêu cầu, để kiểm tra không bị lẫn.
#[derive(Debug)]
pub struct Reply<T> {
    pub id: u64,
    pub result: Result<T, String>,
}

pub type DocId = u64;

/// Yêu cầu gửi tới luồng render. Mỗi biến thể mang kênh trả lời riêng.
pub enum Job {
    Open {
        id: u64,
        path: PathBuf,
        password: Option<zeroize::Zeroizing<String>>,
        reply: Sender<Reply<DocId>>,
    },
    PageCount {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<usize>>,
    },
    /// Whether the PDF contains at least one signed digital signature field (R4.05, R4.22).
    HasSignatures {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<bool>>,
    },
    /// Thuộc tính tài liệu (R2.27): phiên bản, số trang, khổ trang đầu, metadata.
    Properties {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<crate::props::DocProps>>,
    },
    /// Kích thước trang tính bằng point (1/72 inch): (rộng, cao).
    PageSize {
        id: u64,
        doc: DocId,
        index: usize,
        reply: Sender<Reply<(f32, f32)>>,
    },
    /// PDF document outline/bookmarks, flattened in reading order (R2.22).
    Bookmarks {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<Vec<Bookmark>>>,
    },
    Render {
        id: u64,
        doc: DocId,
        index: usize,
        width: u32,
        height: u32,
        reply: Sender<Reply<PageImage>>,
    },
    /// Chữ và hộp từng ký tự của một trang (R2.25a). Trang scan trả danh sách rỗng.
    PageText {
        id: u64,
        doc: DocId,
        index: usize,
        reply: Sender<Reply<PageText>>,
    },
    /// Form environment inspection (R4.21): form type, JS/XFA isolation flags.
    FormInfo {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<DocFormInfo>>,
    },
    /// Interactive form widget descriptors on a page in displayed points (R4.21).
    PageFormWidgets {
        id: u64,
        doc: DocId,
        index: usize,
        reply: Sender<Reply<PageWidgets>>,
    },
    Close {
        id: u64,
        doc: DocId,
        reply: Sender<Reply<()>>,
    },
}

/// Phía UI giữ bản sao này. Gửi yêu cầu và nhận id tự tăng.
#[derive(Clone)]
pub struct RenderHandle {
    tx: Sender<Job>,
    next_id: Arc<AtomicU64>,
    form_counters: Arc<FormEnvCounters>,
}

impl RenderHandle {
    /// Cấp id mới cho yêu cầu tiếp theo. Dùng khi tự gắn id vào job.
    pub fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Gửi job cho luồng render. Lỗi nếu luồng đã dừng.
    pub fn send(&self, job: Job) -> Result<(), String> {
        self.tx
            .send(job)
            .map_err(|_| "luồng render đã dừng".to_string())
    }

    /// Snapshot of currently active and lifetime PDFium form-fill environments (R4.21).
    pub fn form_env_stats(&self) -> FormEnvStats {
        self.form_counters.snapshot()
    }
}

/// Khởi động luồng render và chờ nó nạp pdfium xong. `dll_dir` là thư mục có pdfium.dll.
pub fn spawn(dll_dir: PathBuf) -> Result<RenderHandle, String> {
    let (tx, rx) = channel::<Job>();
    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    let counters = Arc::new(FormEnvCounters::default());
    let thread_counters = Arc::clone(&counters);
    thread::Builder::new()
        .name("chef-pdfium".into())
        .spawn(move || run(dll_dir, rx, ready_tx, thread_counters))
        .map_err(|e| format!("không tạo được luồng render: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "luồng render thoát khi khởi động".to_string())??;
    Ok(RenderHandle {
        tx,
        next_id: Arc::new(AtomicU64::new(1)),
        form_counters: counters,
    })
}

fn run(
    dll_dir: PathBuf,
    rx: Receiver<Job>,
    ready: Sender<Result<(), String>>,
    counters: Arc<FormEnvCounters>,
) {
    let pdfium = match bind(&dll_dir) {
        Ok(p) => {
            let _ = ready.send(Ok(()));
            p
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let mut docs: HashMap<DocId, TrackedDoc<'_>> = HashMap::new();
    let mut next_doc: DocId = 1;

    while let Ok(job) = rx.recv() {
        match job {
            Job::Open {
                id,
                path,
                password,
                reply,
            } => {
                let had_password = password.is_some();
                let result = pdfium
                    .load_pdf_from_file(&path, password.as_ref().map(|value| value.as_str()))
                    .map_err(|e| open_error(&path, &e, had_password))
                    .map(|doc| {
                        let key = next_doc;
                        next_doc += 1;
                        docs.insert(key, TrackedDoc::new(doc, Arc::clone(&counters)));
                        key
                    });
                let _ = reply.send(Reply { id, result });
            }
            Job::PageCount { id, doc, reply } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .map(|d| d.doc().pages().len() as usize);
                let _ = reply.send(Reply { id, result });
            }
            Job::HasSignatures { id, doc, reply } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .map(|d| has_signed_signatures(d.doc()));
                let _ = reply.send(Reply { id, result });
            }
            Job::Properties { id, doc, reply } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .map(|d| crate::props::read(d.doc()));
                let _ = reply.send(Reply { id, result });
            }
            Job::PageSize {
                id,
                doc,
                index,
                reply,
            } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .and_then(|d| d.doc().pages().get(index as i32).map_err(|e| e.to_string()))
                    .map(|p| (p.width().value, p.height().value));
                let _ = reply.send(Reply { id, result });
            }
            Job::Bookmarks { id, doc, reply } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .map(|d| read_bookmarks(d.doc()));
                let _ = reply.send(Reply { id, result });
            }
            Job::Render {
                id,
                doc,
                index,
                width,
                height,
                reply,
            } => {
                let result = render_page(&docs, doc, index, width, height);
                let _ = reply.send(Reply { id, result });
            }
            Job::PageText {
                id,
                doc,
                index,
                reply,
            } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .and_then(|d| d.doc().pages().get(index as i32).map_err(|e| e.to_string()))
                    .and_then(|p| crate::text::read_page(&p));
                let _ = reply.send(Reply { id, result });
            }
            Job::FormInfo { id, doc, reply } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .map(|d| inspect_document(d.doc()));
                let _ = reply.send(Reply { id, result });
            }
            Job::PageFormWidgets {
                id,
                doc,
                index,
                reply,
            } => {
                let result = docs
                    .get(&doc)
                    .ok_or_else(|| format!("không có tài liệu {doc}"))
                    .and_then(|d| {
                        d.doc()
                            .pages()
                            .get(index as i32)
                            .map_err(|e| e.to_string())
                            .map(|p| read_page_widgets(&p, index))
                    });
                let _ = reply.send(Reply { id, result });
            }
            Job::Close { id, doc, reply } => {
                let result = if docs.remove(&doc).is_some() {
                    Ok(())
                } else {
                    Err(format!("không có tài liệu {doc}"))
                };
                let _ = reply.send(Reply { id, result });
            }
        }
    }
}

fn read_bookmarks(document: &PdfDocument<'_>) -> Vec<Bookmark> {
    use std::collections::HashSet;

    // Traverse iteratively so unusually deep outlines cannot overflow the Rust stack. PDFium
    // handles are tracked to avoid loops in malformed bookmark graphs.
    let mut result = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = Vec::new();
    if let Some(root) = document.bookmarks().root() {
        pending.push((root, 0usize));
    }
    while let Some((bookmark, depth)) = pending.pop() {
        if !visited.insert(bookmark.clone()) {
            continue;
        }
        if let Some(sibling) = bookmark.next_sibling() {
            pending.push((sibling, depth));
        }
        if depth < 256
            && let Some(child) = bookmark.first_child()
        {
            pending.push((child, depth + 1));
        }
        let page_index = bookmark
            .destination()
            .and_then(|destination| destination.page_index().ok())
            .and_then(|index| usize::try_from(index).ok());
        result.push(Bookmark {
            title: bookmark.title().unwrap_or_default(),
            page_index,
            depth,
        });
    }
    result
}

fn render_page(
    docs: &HashMap<DocId, TrackedDoc<'_>>,
    doc: DocId,
    index: usize,
    width: u32,
    height: u32,
) -> Result<PageImage, String> {
    let d = docs
        .get(&doc)
        .ok_or_else(|| format!("không có tài liệu {doc}"))?;
    let page = d
        .doc()
        .pages()
        .get(index as i32)
        .map_err(|e| format!("trang {index}: {e}"))?;
    let config = configure_render(
        PdfRenderConfig::new()
            .set_target_size(width as i32, height as i32)
            // `as_raw_bytes()` must match the BGRA contract used by PageImage and GPUI RenderImage.
            // pdfium-render defaults to reversed byte order (RGBA), which swaps red and blue here.
            .set_reverse_byte_order(false),
        d.has_form_env(),
    );
    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| format!("render trang {index}: {e}"))?;
    let bgra = bitmap.as_raw_bytes();
    let expected = (width as usize) * (height as usize) * 4;
    if bgra.len() != expected {
        return Err(format!("kích thước bitmap {} khác {expected}", bgra.len()));
    }
    Ok(PageImage {
        width,
        height,
        bgra,
    })
}

/// Returns true if the document has at least one *signed* signature field (matching core's
/// `has_signatures`: unsigned/empty `/FT /Sig` placeholders do not lock editing).
fn has_signed_signatures(doc: &PdfDocument<'_>) -> bool {
    doc.signatures().iter().any(|sig| {
        !sig.bytes().is_empty()
            || sig.signing_date().is_some()
            || sig.reason().is_some()
            || sig.modification_detection_permission().is_ok()
    })
}

/// Chuyển lỗi mở của pdfium thành thông báo. Lỗi mật khẩu thành mã riêng, không kèm mật khẩu.
fn open_error(path: &std::path::Path, e: &PdfiumError, had_password: bool) -> String {
    if matches!(
        e,
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)
    ) {
        return if had_password {
            PASSWORD_WRONG
        } else {
            PASSWORD_REQUIRED
        }
        .to_string();
    }
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let reason = match e {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FormatError) => {
            "tệp bị hỏng hoặc không phải PDF.".to_string()
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FileError) => {
            "không đọc được tệp (không tìm thấy hoặc đang bị khóa).".to_string()
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::SecurityError) => {
            "cài đặt bảo mật của tệp không cho mở.".to_string()
        }
        other => format!("lỗi không xác định ({other:?})."),
    };
    format!("Không mở được {name}: {reason}")
}

#[cfg(test)]
mod open_error_tests {
    use super::*;

    fn message(e: PdfiumInternalError) -> String {
        open_error(
            std::path::Path::new(r"\\?\C:\Users\An\Hồ sơ\hop-dong.pdf"),
            &PdfiumError::PdfiumLibraryInternalError(e),
            false,
        )
    }

    #[test]
    fn format_error_says_the_file_is_damaged_in_vietnamese_with_the_file_name_only() {
        let m = message(PdfiumInternalError::FormatError);
        assert_eq!(
            m,
            "Không mở được hop-dong.pdf: tệp bị hỏng hoặc không phải PDF."
        );
        assert!(!m.contains("Pdfium") && !m.contains('\\'), "{m}");
    }

    #[test]
    fn file_and_security_errors_have_their_own_vietnamese_message() {
        assert!(message(PdfiumInternalError::FileError).contains("không đọc được tệp"));
        assert!(message(PdfiumInternalError::SecurityError).contains("bảo mật"));
    }

    #[test]
    fn unknown_errors_keep_the_file_name_and_the_cause() {
        let m = message(PdfiumInternalError::Unknown);
        assert!(m.starts_with("Không mở được hop-dong.pdf"), "{m}");
        assert!(m.contains("Unknown"), "{m}");
    }

    #[test]
    fn password_errors_stay_machine_codes() {
        let e = PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError);
        let p = std::path::Path::new("a.pdf");
        assert_eq!(open_error(p, &e, false), PASSWORD_REQUIRED);
        assert_eq!(open_error(p, &e, true), PASSWORD_WRONG);
    }
}
