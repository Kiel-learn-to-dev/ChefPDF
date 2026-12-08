//! In ra máy in (TASKS_RUST R9.03, FEATURES A7).
//!
//! Hộp thoại in của Windows (`PrintDlgW`: chọn máy in, khoảng trang, số bản), rồi in qua GDI: mỗi trang
//! được render từ tài liệu đang xem (kể cả bản sửa chưa lưu) ở tối đa 300 dpi và vẽ vừa khít, căn giữa
//! vùng in được. In ra PDF bằng "Microsoft Print to PDF" hoạt động như mọi máy in khác.
//!
//! In không sửa tài liệu nên không phải Operation của lõi. Hộp thoại in là của hệ điều hành (không viết
//! tay): đó là điều tiêu chí R9.03 yêu cầu.
//!
//! Kiểm bằng E2E: biến `CHEF_E2E_PRINT=máy in|file xuất|từ-đến` bỏ qua hộp thoại và đặt luôn máy in, file
//! xuất (nhờ `DOCINFOW.lpszOutput`, không hỏi tên file) và khoảng trang.

use std::path::PathBuf;

/// Trang (đếm từ 0) trong khoảng người dùng chọn `from..=to` (đếm từ 1) của tài liệu `count` trang.
/// Khoảng ngược được đảo, ngoài tài liệu thì cắt; rỗng khi tài liệu không có trang.
pub fn pages_in_range(from: usize, to: usize, count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
    let lo = lo.clamp(1, count);
    let hi = hi.clamp(1, count);
    (lo - 1..hi).collect()
}

/// Đặt ảnh `page_w` × `page_h` (cùng đơn vị) vào vùng `area_w` × `area_h` pixel: giữ tỉ lệ, vừa khít,
/// căn giữa. Trả `(x, y, rộng, cao)`.
pub fn fit_center(page_w: f64, page_h: f64, area_w: i32, area_h: i32) -> (i32, i32, i32, i32) {
    if page_w <= 0.0 || page_h <= 0.0 || area_w <= 0 || area_h <= 0 {
        return (0, 0, area_w.max(0), area_h.max(0));
    }
    let scale = (f64::from(area_w) / page_w).min(f64::from(area_h) / page_h);
    let w = ((page_w * scale).round() as i32).clamp(1, area_w);
    let h = ((page_h * scale).round() as i32).clamp(1, area_h);
    ((area_w - w) / 2, (area_h - h) / 2, w, h)
}

/// Kích thước bitmap render cho một trang in: vừa vùng in nhưng không quá `max_dpi` so với khổ trang
/// (điểm, 72 pt = 1 inch), và không quá `max_side` pixel mỗi cạnh để một trang không phình bộ nhớ.
pub fn render_size(
    page_w_pt: f64,
    page_h_pt: f64,
    dest_w: i32,
    dest_h: i32,
    max_dpi: f64,
    max_side: i32,
) -> (u32, u32) {
    let cap_w = (page_w_pt / 72.0 * max_dpi).round().max(1.0);
    let cap_h = (page_h_pt / 72.0 * max_dpi).round().max(1.0);
    let mut w = f64::from(dest_w).min(cap_w).max(1.0);
    let mut h = f64::from(dest_h).min(cap_h).max(1.0);
    let side = f64::from(max_side.max(1));
    if w > side || h > side {
        let k = (side / w).min(side / h);
        w = (w * k).max(1.0);
        h = (h * k).max(1.0);
    }
    (w.round() as u32, h.round() as u32)
}

/// Biến E2E `máy in|file xuất|từ-đến` (hoặc `máy in|file xuất` cho mọi trang).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct E2ePrint {
    pub printer: String,
    pub output: PathBuf,
    pub range: Option<(usize, usize)>,
}

pub fn parse_e2e_print(raw: &str) -> Option<E2ePrint> {
    let mut parts = raw.split('|');
    let printer = parts.next()?.trim();
    let output = parts.next()?.trim();
    if printer.is_empty() || output.is_empty() {
        return None;
    }
    let range = match parts.next().map(str::trim).filter(|r| !r.is_empty()) {
        None => None,
        Some(r) => {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        }
    };
    Some(E2ePrint {
        printer: printer.to_string(),
        output: PathBuf::from(output),
        range,
    })
}

#[cfg(windows)]
pub use imp::{begin, choose, end, run_in_sta, spool};

#[cfg(windows)]
mod imp {
    use super::{E2ePrint, fit_center, pages_in_range, parse_e2e_print, render_size};
    use chef_pdf::render::{DocId, Job, RenderHandle};
    use std::path::PathBuf;
    use std::sync::mpsc::channel;
    use windows::Win32::Foundation::{GlobalFree, HWND};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps,
        HALFTONE, HDC, HORZRES, LOGPIXELSX, SRCCOPY, SetStretchBltMode, StretchDIBits, VERTRES,
    };
    use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, PD_NOSELECTION, PD_PAGENUMS, PD_RETURNDC,
        PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW, PrintDlgW,
    };
    use windows::core::PCWSTR;

    /// Máy in đã chọn: DC của máy in (mang qua luồng nền dưới dạng số nguyên), các trang (từ 0) và số bản.
    pub struct PrintTarget {
        hdc: isize,
        /// Máy in của biến E2E: DC mở lười trong luồng nền (mở trên luồng giao diện thì CreateDCW hỏng).
        e2e_printer: Option<String>,
        pub pages: Vec<usize>,
        pub copies: u32,
        output: Option<PathBuf>,
    }

    impl Drop for PrintTarget {
        fn drop(&mut self) {
            if self.hdc != 0 {
                // SAFETY: hdc do CreateDCW/PrintDlgW cấp và chỉ được xóa một lần ở đây.
                unsafe {
                    let _ = DeleteDC(HDC(self.hdc));
                }
            }
        }
    }

    static PRINTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Bắt đầu một lần in; `false` nếu đang có lần in khác (hộp thoại in không chủ nên không modal).
    pub fn begin() -> bool {
        !PRINTING.swap(true, std::sync::atomic::Ordering::SeqCst)
    }

    /// Kết thúc lần in, cặp với `begin`.
    pub fn end() {
        PRINTING.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Chạy `f` trên luồng mới có COM (STA): hộp thoại in của Windows dùng COM và làm hỏng tiến trình
    /// (access violation) khi chạy trên luồng nền chưa khởi tạo COM.
    pub fn run_in_sta<R: Send + 'static>(
        f: impl FnOnce() -> R + Send + 'static,
    ) -> std::sync::mpsc::Receiver<R> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: khởi tạo COM cho riêng luồng này, gỡ khi luồng xong.
            let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = f();
            if inited {
                // SAFETY: cặp với CoInitializeEx thành công ở trên, cùng luồng.
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(result);
        });
        rx
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Hỏi người dùng (hộp thoại in của Windows) hoặc dùng biến E2E. `None` khi hủy hoặc lỗi.
    /// `current` là trang đang xem (từ 0), dùng làm khoảng mặc định của hộp thoại.
    pub fn choose(page_count: usize, current: usize) -> Result<Option<PrintTarget>, String> {
        if page_count == 0 {
            return Ok(None);
        }
        if let Some(e2e) = std::env::var("CHEF_E2E_PRINT")
            .ok()
            .filter(|_| std::env::var_os("CHEF_E2E").is_some())
            .and_then(|raw| parse_e2e_print(&raw))
        {
            return e2e_target(&e2e, page_count).map(Some);
        }
        let mut dlg = PRINTDLGW {
            lStructSize: std::mem::size_of::<PRINTDLGW>() as u32,
            // Không đặt cửa sổ chủ: với cửa sổ GPUI làm chủ, hộp thoại in không bao giờ hiện (kiểm trên
            // máy thật), còn không chủ thì hiện bình thường. `begin` chặn mở hai lần cùng lúc.
            hwndOwner: HWND(0),
            Flags: PD_RETURNDC | PD_PAGENUMS | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
            nFromPage: (current + 1).min(page_count).min(u16::MAX as usize) as u16,
            nToPage: (current + 1).min(page_count).min(u16::MAX as usize) as u16,
            nMinPage: 1,
            nMaxPage: page_count.min(u16::MAX as usize) as u16,
            nCopies: 1,
            ..Default::default()
        };
        crate::dialogs::spawn_e2e_closer();
        // SAFETY: `dlg` đã khởi tạo đúng cỡ; hộp thoại chạy đồng bộ trên luồng gọi.
        let ok = unsafe { PrintDlgW(&mut dlg) }.as_bool();
        // SAFETY: hDevMode/hDevNames (nếu có) do hộp thoại cấp cho ta giải phóng.
        unsafe {
            if !dlg.hDevMode.is_invalid() {
                let _ = GlobalFree(dlg.hDevMode);
            }
            if !dlg.hDevNames.is_invalid() {
                let _ = GlobalFree(dlg.hDevNames);
            }
        }
        if !ok {
            // SAFETY: đọc mã lỗi của hộp thoại chung vừa chạy trên luồng này; 0 là người dùng hủy.
            let code = unsafe { CommDlgExtendedError() }.0;
            if !dlg.hDC.is_invalid() {
                // SAFETY: DC do hộp thoại trả về, ta là chủ.
                unsafe {
                    let _ = DeleteDC(dlg.hDC);
                }
            }
            if code != 0 {
                return Err(format!("hộp thoại in lỗi 0x{code:04X}"));
            }
            return Ok(None);
        }
        if dlg.hDC.is_invalid() {
            return Err("không lấy được máy in".into());
        }
        // Cờ PD_PAGENUMS còn bật nghĩa là người dùng chọn khoảng trang; không thì in cả tài liệu.
        let pages = if dlg.Flags.0 & PD_PAGENUMS.0 != 0 {
            pages_in_range(dlg.nFromPage as usize, dlg.nToPage as usize, page_count)
        } else {
            pages_in_range(1, page_count, page_count)
        };
        Ok(Some(PrintTarget {
            hdc: dlg.hDC.0,
            e2e_printer: None,
            pages,
            copies: u32::from(dlg.nCopies.max(1)),
            output: None,
        }))
    }

    fn e2e_target(e2e: &E2ePrint, page_count: usize) -> Result<PrintTarget, String> {
        let (from, to) = e2e.range.unwrap_or((1, page_count));
        Ok(PrintTarget {
            hdc: 0,
            e2e_printer: Some(e2e.printer.clone()),
            pages: pages_in_range(from, to, page_count),
            copies: 1,
            output: Some(e2e.output.clone()),
        })
    }

    /// Mở DC của máy in có tên (E2E). Gọi trong luồng spool.
    fn open_named(printer: &str) -> Result<isize, String> {
        let driver = wide("WINSPOOL");
        let name = wide(printer);
        // SAFETY: các chuỗi kết thúc bằng 0 và sống suốt lời gọi.
        let hdc = unsafe {
            CreateDCW(
                PCWSTR::from_raw(driver.as_ptr()),
                PCWSTR::from_raw(name.as_ptr()),
                PCWSTR::null(),
                None,
            )
        };
        if hdc.is_invalid() {
            return Err(format!(
                "không mở được máy in {printer} ({})",
                windows::core::Error::from_win32()
            ));
        }
        Ok(hdc.0)
    }

    /// Gửi các trang tới máy in. Chạy trên luồng nền (render và spool có thể lâu). Lỗi giữa chừng thì
    /// hủy cả lệnh in (`AbortDoc`), không để tài liệu nửa vời trong hàng đợi.
    pub fn spool(
        mut target: PrintTarget,
        handle: &RenderHandle,
        doc: DocId,
        sizes: &[(f32, f32)],
        title: &str,
    ) -> Result<usize, String> {
        if target.hdc == 0
            && let Some(printer) = target.e2e_printer.clone()
        {
            target.hdc = open_named(&printer)?;
        }
        let hdc = HDC(target.hdc);
        let name = wide(title);
        let output = target
            .output
            .as_ref()
            .map(|p| wide(&p.display().to_string()));
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR::from_raw(name.as_ptr()),
            lpszOutput: output
                .as_ref()
                .map_or(PCWSTR::null(), |o| PCWSTR::from_raw(o.as_ptr())),
            lpszDatatype: PCWSTR::null(),
            fwType: 0,
        };
        // SAFETY: hdc hợp lệ trong suốt `target`; `info` và các chuỗi sống đến hết hàm.
        if unsafe { StartDocW(hdc, &info) } <= 0 {
            return Err("máy in không nhận lệnh in".into());
        }
        let result = print_pages(&target, handle, doc, sizes);
        // SAFETY: cùng hdc đã StartDoc ở trên.
        unsafe {
            match &result {
                Ok(_) => {
                    EndDoc(hdc);
                }
                Err(_) => {
                    AbortDoc(hdc);
                }
            }
        }
        result
    }

    fn print_pages(
        target: &PrintTarget,
        handle: &RenderHandle,
        doc: DocId,
        sizes: &[(f32, f32)],
    ) -> Result<usize, String> {
        let hdc = HDC(target.hdc);
        // SAFETY: hdc hợp lệ; chỉ đọc thông số thiết bị.
        let (area_w, area_h, dpi) = unsafe {
            (
                GetDeviceCaps(hdc, HORZRES),
                GetDeviceCaps(hdc, VERTRES),
                f64::from(GetDeviceCaps(hdc, LOGPIXELSX)),
            )
        };
        let mut printed = 0;
        for _ in 0..target.copies {
            for &index in &target.pages {
                let (pw, ph) = sizes
                    .get(index)
                    .copied()
                    .map(|(w, h)| (f64::from(w), f64::from(h)))
                    .ok_or_else(|| format!("không có trang {}", index + 1))?;
                let (x, y, w, h) = fit_center(pw, ph, area_w, area_h);
                let (rw, rh) = render_size(pw, ph, w, h, dpi.clamp(72.0, 300.0), 6000);
                let (tx, rx) = channel();
                let id = handle.next_id();
                handle.send(Job::Render {
                    id,
                    doc,
                    index,
                    width: rw,
                    height: rh,
                    reply: tx,
                })?;
                let image = rx
                    .recv()
                    .map_err(|_| "luồng render không trả lời".to_string())?
                    .result?;
                // pdfium để alpha 255 trên nền trắng; ép đục để DIB 32 bit không in đen vì alpha 0.
                let mut bgra = image.bgra;
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: image.width as i32,
                        // Âm: hàng đầu là hàng trên cùng, đúng thứ tự của pdfium.
                        biHeight: -(image.height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                // SAFETY: hdc trong StartDoc; `bgra` đủ image.width × image.height × 4 byte (render_page
                // kiểm đúng kích thước), sống suốt lời gọi.
                let drawn = unsafe {
                    if StartPage(hdc) <= 0 {
                        return Err("máy in không nhận trang".into());
                    }
                    SetStretchBltMode(hdc, HALFTONE);
                    let lines = StretchDIBits(
                        hdc,
                        x,
                        y,
                        w,
                        h,
                        0,
                        0,
                        image.width as i32,
                        image.height as i32,
                        Some(bgra.as_ptr().cast()),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                    let ended = EndPage(hdc);
                    (lines, ended)
                };
                if drawn.0 == 0 || drawn.1 <= 0 {
                    return Err(format!("không in được trang {}", index + 1));
                }
                printed += 1;
            }
        }
        Ok(printed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_keys_exist_in_both_languages() {
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in [
                "print.done",
                "print.error",
                "print.unsupported",
                "commands.print",
            ] {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }

    #[test]
    fn range_is_one_based_clamped_and_ordered() {
        assert_eq!(pages_in_range(2, 4, 10), vec![1, 2, 3]);
        assert_eq!(pages_in_range(4, 2, 10), vec![1, 2, 3]);
        assert_eq!(pages_in_range(0, 3, 10), vec![0, 1, 2]);
        assert_eq!(pages_in_range(8, 99, 10), vec![7, 8, 9]);
        assert_eq!(pages_in_range(1, 1, 1), vec![0]);
        assert!(pages_in_range(1, 5, 0).is_empty());
    }

    #[test]
    fn fit_keeps_ratio_and_centers() {
        // A4 dọc vào vùng rộng hơn: cao khít, hai bên chừa đều.
        let (x, y, w, h) = fit_center(595.0, 842.0, 2000, 2000);
        assert_eq!(h, 2000);
        assert!((f64::from(w) / f64::from(h) - 595.0 / 842.0).abs() < 0.01);
        assert_eq!(y, 0);
        assert_eq!(x, (2000 - w) / 2);
        // Trang ngang vào vùng dọc: rộng khít, trên dưới chừa đều.
        let (x, y, w, h) = fit_center(842.0, 595.0, 1000, 2000);
        assert_eq!((x, w), (0, 1000));
        assert_eq!(y, (2000 - h) / 2);
        // Đầu vào hỏng không làm hoảng.
        assert_eq!(fit_center(0.0, 0.0, 100, 50), (0, 0, 100, 50));
        assert_eq!(fit_center(10.0, 10.0, 0, 0), (0, 0, 0, 0));
    }

    #[test]
    fn render_size_caps_dpi_and_side() {
        // A4 ở 300 dpi: 2480 × 3508; vùng in lớn hơn thì bị chặn ở 300 dpi.
        let (w, h) = render_size(595.0, 842.0, 9000, 12000, 300.0, 6000);
        assert!(
            (2478..=2482).contains(&w) && (3505..=3511).contains(&h),
            "{w}×{h}"
        );
        // Vùng in nhỏ hơn mức 300 dpi thì theo vùng in.
        assert_eq!(render_size(595.0, 842.0, 500, 700, 300.0, 6000), (500, 700));
        // Khổ rất lớn bị chặn cạnh dài.
        let (w, h) = render_size(5000.0, 10000.0, 20000, 20000, 300.0, 6000);
        assert!(
            w <= 6000 && h <= 6000 && (w == 6000 || h == 6000),
            "{w}×{h}"
        );
    }

    #[test]
    fn e2e_variable_parses_printer_output_and_range() {
        let a = parse_e2e_print("Microsoft Print to PDF|C:\\t\\out.pdf|2-3").unwrap();
        assert_eq!(a.printer, "Microsoft Print to PDF");
        assert_eq!(a.output, PathBuf::from("C:\\t\\out.pdf"));
        assert_eq!(a.range, Some((2, 3)));
        assert_eq!(parse_e2e_print("P|o.pdf|4").unwrap().range, Some((4, 4)));
        assert_eq!(parse_e2e_print("P|o.pdf").unwrap().range, None);
        assert_eq!(parse_e2e_print("P||1-2"), None);
        assert_eq!(parse_e2e_print("|o.pdf"), None);
        assert_eq!(parse_e2e_print("P|o.pdf|a-b"), None);
    }
}
