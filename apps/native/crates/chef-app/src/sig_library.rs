//! Thư viện ảnh chữ ký, con dấu, chữ ký tắt và logo (TASKS_RUST R6.07, R6.10; FEATURES I19–I23).
//!
//! Mô hình thuần: danh sách mục (`sig-index.json`) và các ảnh PNG đã niêm phong bằng `sig_vault::Vault`
//! (`sigimg/<id>.enc`, khuôn `CHLIB1`). File ảnh trên đĩa không đọc được như PNG; không có khóa thì không
//! mở được. Danh sách (tên, loại) không bí mật nên để dạng rõ; ảnh thì luôn mã hóa.
#![allow(dead_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use aes_gcm::aead::OsRng;
use aes_gcm::aead::rand_core::RngCore;
use serde_json::{Value, json};

use crate::sig_vault::{Vault, VaultError};

/// Các loại mục (theo thứ tự hiện trong giao diện) và độ dài tên tối đa dùng chung với `sig_library_model`.
pub use crate::sig_library_model::{KINDS, NAME_MAX as NAME_MAX_CHARS};
pub const MAX_ITEMS: usize = 100;
/// Ảnh nhập vào dài nhất một cạnh (pixel): ảnh lớn hơn được thu nhỏ trước khi mã hóa.
pub const MAX_SIDE: u32 = 1600;
/// File ảnh nguồn lớn nhất chấp nhận (byte).
pub const MAX_SOURCE_BYTES: u64 = 25 * 1024 * 1024;
const INDEX_FILE: &str = "sig-index.json";
const IMAGE_DIR: &str = "sigimg";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibError {
    Full,
    BadImage(String),
    Vault(VaultError),
    Io(String),
}

impl From<VaultError> for LibError {
    fn from(e: VaultError) -> Self {
        LibError::Vault(e)
    }
}

impl From<io::Error> for LibError {
    fn from(e: io::Error) -> Self {
        LibError::Io(e.to_string())
    }
}

/// Tên đã dọn: bỏ khoảng trắng đầu cuối, gộp khoảng trắng liền nhau, tối đa `NAME_MAX_CHARS` ký tự; rỗng thì dùng `fallback`.
pub fn clean_name(raw: &str, fallback: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = joined.chars().take(NAME_MAX_CHARS).collect();
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

/// Loại hợp lệ; lạ thì về "signature".
pub fn clean_kind(raw: &str) -> &'static str {
    KINDS
        .iter()
        .copied()
        .find(|k| *k == raw)
        .unwrap_or(KINDS[0])
}

fn new_id() -> String {
    let mut bytes = [0u8; 8];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Id an toàn để ghép vào đường dẫn: chỉ chữ số hex thường, 16 ký tự.
fn safe_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Ảnh bất kỳ (PNG, JPG…) thành PNG, thu nhỏ nếu quá `MAX_SIDE`. Giữ độ trong suốt của PNG.
pub fn to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > MAX_SIDE {
        img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Hai màu ô caro nền xem trước (ảnh trong suốt hiện rõ), cạnh ô 8 điểm ảnh.
pub const CHECKER_LIGHT: u8 = 255;
pub const CHECKER_DARK: u8 = 217;
const CHECKER_TILE: u32 = 8;

/// Ảnh thu nhỏ cho danh sách: vừa khung `max_w` × `max_h`, BGRA (đúng thứ tự của RenderImage), đặt lên nền
/// caro để thấy phần trong suốt. Trả (rộng, cao, byte BGRA).
pub fn thumbnail_bgra(png: &[u8], max_w: u32, max_h: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::load_from_memory(png).map_err(|e| e.to_string())?;
    let small = img.thumbnail(max_w, max_h).to_rgba8();
    let (w, h) = small.dimensions();
    let mut raw = small.into_raw();
    for (index, px) in raw.chunks_exact_mut(4).enumerate() {
        let (x, y) = (index as u32 % w, index as u32 / w);
        let back = if ((x / CHECKER_TILE) + (y / CHECKER_TILE)).is_multiple_of(2) {
            u32::from(CHECKER_LIGHT)
        } else {
            u32::from(CHECKER_DARK)
        };
        let alpha = u32::from(px[3]);
        let mix = |c: u8| ((u32::from(c) * alpha + back * (255 - alpha) + 127) / 255) as u8;
        let (r, g, b) = (mix(px[0]), mix(px[1]), mix(px[2]));
        px.copy_from_slice(&[b, g, r, 255]);
    }
    Ok((w, h, raw))
}

#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
    pub items: Vec<Item>,
}

impl Library {
    /// Mở thư viện trong `dir` (thư mục `library`). Thiếu hoặc hỏng file danh sách thì là thư viện rỗng.
    pub fn load(dir: impl Into<PathBuf>) -> Library {
        let dir = dir.into();
        let items = fs::read(dir.join(INDEX_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .and_then(|v| v.get("items").and_then(Value::as_array).cloned())
            .map(|list| {
                list.iter()
                    .filter_map(|v| {
                        let id = v.get("id")?.as_str()?;
                        if !safe_id(id) {
                            return None;
                        }
                        Some(Item {
                            id: id.to_string(),
                            name: clean_name(v.get("name")?.as_str()?, "—"),
                            kind: clean_kind(v.get("kind").and_then(Value::as_str).unwrap_or(""))
                                .into(),
                        })
                    })
                    .take(MAX_ITEMS)
                    .collect()
            })
            .unwrap_or_default();
        Library { dir, items }
    }

    fn save(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| json!({"id": i.id, "name": i.name, "kind": i.kind}))
            .collect();
        let body = serde_json::to_vec_pretty(&json!({"version": 1, "items": items}))
            .map_err(|e| io::Error::other(e.to_string()))?;
        let tmp = self.dir.join(format!("{INDEX_FILE}.tmp"));
        fs::write(&tmp, body)?;
        fs::rename(&tmp, self.dir.join(INDEX_FILE))
    }

    fn image_path(&self, id: &str) -> PathBuf {
        self.dir.join(IMAGE_DIR).join(format!("{id}.enc"))
    }

    /// Thêm ảnh (PNG đã chuẩn hóa) với tên và loại. Trả id mới.
    pub fn add(
        &mut self,
        vault: &Vault,
        png: &[u8],
        name: &str,
        kind: &str,
        fallback_name: &str,
    ) -> Result<String, LibError> {
        if self.items.len() >= MAX_ITEMS {
            return Err(LibError::Full);
        }
        let sealed = vault.seal_item(png)?;
        let id = new_id();
        fs::create_dir_all(self.dir.join(IMAGE_DIR))?;
        fs::write(self.image_path(&id), sealed)?;
        self.items.push(Item {
            id: id.clone(),
            name: clean_name(name, fallback_name),
            kind: clean_kind(kind).into(),
        });
        if let Err(e) = self.save() {
            // Danh sách không ghi được thì không để lại ảnh mồ côi.
            self.items.pop();
            let _ = fs::remove_file(self.image_path(&id));
            return Err(e.into());
        }
        Ok(id)
    }

    /// Đọc ảnh PNG của một mục (cần kho đã mở khóa).
    pub fn read(&self, vault: &Vault, id: &str) -> Result<Vec<u8>, LibError> {
        if !safe_id(id) || !self.items.iter().any(|i| i.id == id) {
            return Err(LibError::Io("không có mục này".into()));
        }
        let sealed = fs::read(self.image_path(id))?;
        Ok(vault.open_item(&sealed)?)
    }

    /// Đổi tên một mục. `false` khi không có mục.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<bool, LibError> {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Ok(false);
        };
        item.name = clean_name(name, &item.name.clone());
        self.save()?;
        Ok(true)
    }

    /// Xóa một mục và file ảnh của nó. `false` khi không có mục.
    pub fn remove(&mut self, id: &str) -> Result<bool, LibError> {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return Ok(false);
        };
        let item = self.items.remove(pos);
        self.save()?;
        let _ = fs::remove_file(self.image_path(&item.id));
        Ok(true)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sig_vault::KdfParams;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chef-siglib-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Tham số Argon2 nhẹ cho test.
    const FAST: KdfParams = KdfParams {
        mem_kib: 64,
        iterations: 1,
        lanes: 1,
    };

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 0]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn unlocked(dir: &Path) -> Vault {
        let mut v = Vault::new(dir);
        v.create("matkhau123", FAST).unwrap();
        v
    }

    #[test]
    fn names_are_cleaned_and_kinds_defaulted() {
        assert_eq!(clean_name("  Chữ   ký  A ", "x"), "Chữ ký A");
        assert_eq!(clean_name("   ", "Chữ ký"), "Chữ ký");
        assert_eq!(
            clean_name(&"a".repeat(200), "x").chars().count(),
            NAME_MAX_CHARS
        );
        assert_eq!(clean_kind("stamp"), "stamp");
        assert_eq!(clean_kind("???"), "signature");
    }

    #[test]
    fn image_is_stored_encrypted_and_reads_back() {
        let dir = temp_dir("roundtrip");
        let vault = unlocked(&dir);
        let mut lib = Library::load(&dir);
        let png = tiny_png();
        let id = lib.add(&vault, &png, "Chữ ký", "signature", "x").unwrap();
        let raw = fs::read(dir.join("sigimg").join(format!("{id}.enc"))).unwrap();
        assert!(
            !raw.starts_with(&[0x89, 0x50, 0x4e, 0x47]),
            "file đĩa phải không phải PNG"
        );
        assert_eq!(&raw[..6], b"CHLIB1");
        assert_eq!(lib.read(&vault, &id).unwrap(), png);
        // Mở lại từ đĩa vẫn thấy mục.
        let again = Library::load(&dir);
        assert_eq!(again.items.len(), 1);
        assert_eq!(again.items[0].name, "Chữ ký");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_vault_cannot_add_or_read() {
        let dir = temp_dir("locked");
        let mut vault = unlocked(&dir);
        let mut lib = Library::load(&dir);
        let id = lib.add(&vault, &tiny_png(), "A", "logo", "x").unwrap();
        vault.lock();
        assert_eq!(
            lib.add(&vault, &tiny_png(), "B", "logo", "x"),
            Err(LibError::Vault(VaultError::Locked))
        );
        assert_eq!(
            lib.read(&vault, &id),
            Err(LibError::Vault(VaultError::Locked))
        );
        assert_eq!(lib.items.len(), 1, "lần thêm hỏng không để lại mục");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_and_remove_update_disk() {
        let dir = temp_dir("edit");
        let vault = unlocked(&dir);
        let mut lib = Library::load(&dir);
        let id = lib.add(&vault, &tiny_png(), "Cũ", "stamp", "x").unwrap();
        assert!(lib.rename(&id, " Mới ").unwrap());
        assert_eq!(Library::load(&dir).items[0].name, "Mới");
        assert!(lib.rename(&id, "   ").unwrap(), "tên rỗng giữ tên cũ");
        assert_eq!(lib.items[0].name, "Mới");
        assert!(!lib.rename("0000000000000000", "x").unwrap());
        assert!(lib.remove(&id).unwrap());
        assert!(Library::load(&dir).items.is_empty());
        assert!(!dir.join("sigimg").join(format!("{id}.enc")).exists());
        assert!(!lib.remove(&id).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_is_capped() {
        let dir = temp_dir("cap");
        let vault = unlocked(&dir);
        let mut lib = Library::load(&dir);
        lib.items = (0..MAX_ITEMS)
            .map(|i| Item {
                id: format!("{i:016x}"),
                name: "n".into(),
                kind: "logo".into(),
            })
            .collect();
        assert_eq!(
            lib.add(&vault, &tiny_png(), "x", "logo", "x"),
            Err(LibError::Full)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_hostile_index_is_tolerated() {
        let dir = temp_dir("hostile");
        fs::write(
            dir.join("sig-index.json"),
            r#"{"items":[{"id":"../../etc/passwd","name":"x","kind":"logo"},{"id":"0123456789abcdef","name":"ok","kind":"zzz"},{"name":"no id"}]}"#,
        )
        .unwrap();
        let lib = Library::load(&dir);
        assert_eq!(lib.items.len(), 1);
        assert_eq!(lib.items[0].kind, "signature");
        fs::write(dir.join("sig-index.json"), "not json").unwrap();
        assert!(Library::load(&dir).items.is_empty());
        let vault = unlocked(&dir);
        assert!(Library::load(&dir).read(&vault, "../x").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn to_png_normalizes_and_downsizes() {
        let big = image::RgbImage::from_pixel(3200, 800, image::Rgb([200, 0, 0]));
        let mut jpg = Vec::new();
        image::DynamicImage::ImageRgb8(big)
            .write_to(
                &mut std::io::Cursor::new(&mut jpg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let png = to_png(&jpg).unwrap();
        assert_eq!(&png[..8], &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.width(), MAX_SIDE);
        assert_eq!(decoded.height(), 400);
        assert!(to_png(b"not an image").is_err());
    }

    fn png_of(img: image::RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn thumbnail_is_bgra_and_fits() {
        let opaque = png_of(image::RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([10, 20, 30, 255]),
        ));
        let (w, h, raw) = thumbnail_bgra(&opaque, 100, 50).unwrap();
        assert!(w <= 100 && h <= 50);
        assert_eq!(raw.len(), (w * h * 4) as usize);
        // Điểm ảnh gốc (r=10,g=20,b=30) thành B,G,R = 30,20,10.
        assert_eq!(&raw[..4], &[30, 20, 10, 255]);
    }

    #[test]
    fn transparent_parts_of_a_thumbnail_show_a_checkerboard() {
        // Ảnh 24 x 8: hai ô trái trong suốt, ô phải đỏ đục (R6.08 tiêu chí 3: xem trước trên nền caro).
        let mut img = image::RgbaImage::from_pixel(24, 8, image::Rgba([0, 0, 0, 0]));
        for y in 0..8 {
            for x in 16..24 {
                img.put_pixel(x, y, image::Rgba([200, 0, 0, 255]));
            }
        }
        let (w, h, raw) = thumbnail_bgra(&png_of(img), 24, 8).unwrap();
        assert_eq!((w, h), (24, 8));
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * w as usize + x) * 4;
            [raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]
        };
        assert_eq!(px(0, 0), [CHECKER_LIGHT, CHECKER_LIGHT, CHECKER_LIGHT, 255]);
        assert_eq!(px(8, 0), [CHECKER_DARK, CHECKER_DARK, CHECKER_DARK, 255]);
        assert_eq!(px(16, 0), [0, 0, 200, 255]);
        assert!(
            raw.chunks_exact(4).all(|p| p[3] == 255),
            "mọi điểm đều đục sau khi đặt lên nền caro"
        );
    }
}
