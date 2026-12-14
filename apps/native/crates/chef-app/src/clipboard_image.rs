//! R5.14: ảnh trên clipboard thành file PNG để lõi đọc theo đường dẫn (`convert.imagesToPdf`).
//! Phần này không chạm GPUI nên test được: nhận byte và định dạng, trả đường dẫn PNG.
//! Quy tắc theo `clipboardImage.ts` của bản Electron: PNG hợp lệ, không rỗng, tối đa 50 MB.

use std::path::{Path, PathBuf};

/// Giới hạn dung lượng ảnh clipboard (khớp `MAX_CLIPBOARD_PNG_BYTES` của Electron).
pub const MAX_CLIPBOARD_BYTES: usize = 50 * 1024 * 1024;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardImageError {
    /// Clipboard không có ảnh.
    Empty,
    /// Ảnh quá lớn hoặc không đọc được.
    Invalid,
    /// Không ghi được file.
    Write(String),
}

impl ClipboardImageError {
    /// Khóa i18n của thông báo.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Empty => "clipboardImage.none",
            Self::Invalid => "clipboardImage.invalid",
            Self::Write(_) => "clipboardImage.writeFailed",
        }
    }
}

pub fn is_png(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE
}

/// Trả byte PNG: PNG giữ nguyên, định dạng khác (BMP, JPEG...) giải mã rồi mã hóa lại.
pub fn to_png(bytes: &[u8]) -> Result<Vec<u8>, ClipboardImageError> {
    if bytes.is_empty() {
        return Err(ClipboardImageError::Empty);
    }
    if bytes.len() > MAX_CLIPBOARD_BYTES {
        return Err(ClipboardImageError::Invalid);
    }
    if is_png(bytes) {
        return Ok(bytes.to_vec());
    }
    let img = image::load_from_memory(bytes).map_err(|_| ClipboardImageError::Invalid)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| ClipboardImageError::Invalid)?;
    Ok(out.into_inner())
}

/// Lưu ảnh clipboard thành `clip-<id>.png` trong `dir` và trả đường dẫn.
pub fn save_png(bytes: &[u8], dir: &Path) -> Result<PathBuf, ClipboardImageError> {
    let png = to_png(bytes)?;
    std::fs::create_dir_all(dir).map_err(|e| ClipboardImageError::Write(e.to_string()))?;
    let id = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        png.hash(&mut h);
        std::time::SystemTime::now().hash(&mut h);
        std::process::id().hash(&mut h);
        h.finish()
    };
    let path = dir.join(format!("clip-{id:016x}.png"));
    std::fs::write(&path, &png).map_err(|e| ClipboardImageError::Write(e.to_string()))?;
    Ok(path)
}

/// Cửa ngách cho E2E (chỉ khi `CHEF_E2E=1`): thay clipboard thật bằng biến `CHEF_E2E_CLIPBOARD_IMAGE`, để test
/// không ghi vào clipboard của người dùng. Giá trị `none` là clipboard không có ảnh; giá trị khác là đường
/// dẫn file ảnh. `None`: không áp dụng, đọc clipboard thật.
fn e2e_override(
    e2e: Option<&str>,
    value: Option<&str>,
) -> Option<Result<Vec<u8>, ClipboardImageError>> {
    if e2e != Some("1") {
        return None;
    }
    let value = value?;
    if value == "none" {
        return Some(Err(ClipboardImageError::Empty));
    }
    Some(std::fs::read(value).map_err(|_| ClipboardImageError::Invalid))
}

/// Lấy ảnh đầu tiên trên clipboard (nếu có) và lưu vào `dir`.
pub fn capture_from_clipboard(cx: &gpui::App, dir: &Path) -> Result<PathBuf, ClipboardImageError> {
    if let Some(result) = e2e_override(
        std::env::var("CHEF_E2E").ok().as_deref(),
        std::env::var("CHEF_E2E_CLIPBOARD_IMAGE").ok().as_deref(),
    ) {
        return save_png(&result?, dir);
    }
    let item = cx.read_from_clipboard().ok_or(ClipboardImageError::Empty)?;
    let image = item
        .entries()
        .iter()
        .find_map(|entry| match entry {
            gpui::ClipboardEntry::Image(image) => Some(image.bytes.clone()),
            _ => None,
        })
        .ok_or(ClipboardImageError::Empty)?;
    save_png(&image, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn temp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("chef-clip-{tag}-{}", std::process::id()))
    }

    #[test]
    fn e2e_clipboard_override_only_applies_in_e2e_mode() {
        let dir = temp("override");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("in.png");
        std::fs::write(&file, tiny_png()).unwrap();
        let path = file.to_str().unwrap();
        // Không ở chế độ E2E thì bỏ qua cửa ngách (clipboard thật được đọc).
        assert!(e2e_override(None, Some(path)).is_none());
        assert!(e2e_override(Some("0"), Some(path)).is_none());
        assert!(e2e_override(Some("1"), None).is_none());
        // "none" giả lập clipboard không có ảnh.
        assert_eq!(
            e2e_override(Some("1"), Some("none")),
            Some(Err(ClipboardImageError::Empty))
        );
        // Đường dẫn file ảnh: trả byte của file.
        assert_eq!(e2e_override(Some("1"), Some(path)), Some(Ok(tiny_png())));
        // File không đọc được là ảnh hỏng, không phải "không có ảnh".
        assert_eq!(
            e2e_override(Some("1"), Some("Z:/khong/co/file.png")),
            Some(Err(ClipboardImageError::Invalid))
        );
    }

    #[test]
    fn png_is_kept_as_is() {
        let png = tiny_png();
        assert!(is_png(&png));
        assert_eq!(to_png(&png).unwrap(), png);
    }

    #[test]
    fn empty_and_garbage_are_rejected() {
        assert_eq!(to_png(&[]), Err(ClipboardImageError::Empty));
        assert_eq!(to_png(b"not an image"), Err(ClipboardImageError::Invalid));
        assert_eq!(ClipboardImageError::Empty.key(), "clipboardImage.none");
    }

    #[test]
    fn oversized_is_rejected() {
        let big = vec![0u8; MAX_CLIPBOARD_BYTES + 1];
        assert_eq!(to_png(&big), Err(ClipboardImageError::Invalid));
    }

    #[test]
    fn bmp_is_converted_to_png_with_same_size() {
        let img = image::RgbaImage::from_pixel(5, 4, image::Rgba([1, 2, 3, 255]));
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let png = to_png(bmp.get_ref()).unwrap();
        assert!(is_png(&png));
        let back = image::load_from_memory(&png).unwrap();
        assert_eq!((back.width(), back.height()), (5, 4));
    }

    #[test]
    fn save_writes_a_readable_png() {
        let dir = temp("save");
        let path = save_png(&tiny_png(), &dir).unwrap();
        assert!(path.starts_with(&dir));
        let back = image::open(&path).unwrap();
        assert_eq!((back.width(), back.height()), (3, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
