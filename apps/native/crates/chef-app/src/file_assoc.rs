//! Mở PDF bằng Chef PDF (TASKS_RUST R9.02): đăng ký ProgID và "Open with" trong `HKCU\Software\Classes`
//! (không cần quyền quản trị). Windows không cho app tự đặt mặc định: việc đặt mặc định đi qua trang
//! Cài đặt ứng dụng mặc định của Windows (`ms-settings:defaultapps`).
//!
//! Mọi hàm nhận `root` (khóa con của HKCU, mặc định `Software\Classes`) để test dùng khóa tạm.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::Path;

pub const PROG_ID: &str = "ChefPDF.Document";
pub const CLASSES_ROOT: &str = "Software\\Classes";

const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
const KEY_WRITE: u32 = 0x0002_0006;
#[cfg(test)]
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: isize,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam: u32,
        security: *const c_void,
        result: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        key: isize,
        sub_key: *const u16,
        options: u32,
        sam: u32,
        result: *mut isize,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn RegDeleteTreeW(key: isize, sub_key: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ghi một giá trị chuỗi (tên rỗng là giá trị mặc định của khóa). Tạo khóa nếu chưa có.
fn set_string(path: &str, name: &str, value: &str) -> Result<(), String> {
    let path_w = wide(path);
    let mut key = 0isize;
    // SAFETY: con trỏ chỉ đến bộ nhớ sống suốt lời gọi; `key` được đóng ngay sau khi ghi.
    unsafe {
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path_w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        );
        if status != 0 {
            return Err(format!("không tạo được khóa {path} (mã {status})"));
        }
        let name_w = wide(name);
        let value_w = wide(value);
        let status = RegSetValueExW(
            key,
            if name.is_empty() {
                std::ptr::null()
            } else {
                name_w.as_ptr()
            },
            0,
            REG_SZ,
            value_w.as_ptr().cast(),
            (value_w.len() * 2) as u32,
        );
        RegCloseKey(key);
        if status != 0 {
            return Err(format!("không ghi được {path} (mã {status})"));
        }
    }
    Ok(())
}

#[cfg(test)]
fn key_exists(path: &str) -> bool {
    let path_w = wide(path);
    let mut key = 0isize;
    // SAFETY: như `set_string`.
    unsafe {
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, path_w.as_ptr(), 0, KEY_READ, &mut key);
        if status == 0 {
            RegCloseKey(key);
            true
        } else {
            false
        }
    }
}

fn delete_tree(path: &str) {
    let path_w = wide(path);
    // SAFETY: như `set_string`. Khóa không có thì bỏ qua.
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, path_w.as_ptr());
    }
}

/// Đăng ký ProgID và "Mở bằng" cho `.pdf`. Gọi lại nhiều lần an toàn (ghi đè cùng giá trị).
pub fn register(exe: &Path, root: &str) -> Result<(), String> {
    let exe = exe.display().to_string();
    let command = format!("\"{exe}\" \"%1\"");
    let prog = format!("{root}\\{PROG_ID}");
    set_string(&prog, "", "Chef PDF - tài liệu PDF")?;
    set_string(&prog, "FriendlyTypeName", "Tài liệu PDF (Chef PDF)")?;
    set_string(&format!("{prog}\\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
    set_string(&format!("{prog}\\shell"), "", "open")?;
    set_string(&format!("{prog}\\shell\\open"), "", "Mở bằng Chef PDF")?;
    set_string(&format!("{prog}\\shell\\open\\command"), "", &command)?;
    // Mục "Open with" của .pdf trỏ về ProgID.
    set_string(&format!("{root}\\.pdf\\OpenWithProgids"), PROG_ID, "")?;
    // Mục Applications cho hộp thoại "Mở bằng" của Explorer.
    let app = format!("{root}\\Applications\\ChefPDF.exe");
    set_string(&app, "FriendlyAppName", "Chef PDF")?;
    set_string(&format!("{app}\\shell\\open\\command"), "", &command)?;
    set_string(&format!("{app}\\SupportedTypes"), ".pdf", "")?;
    Ok(())
}

/// Gỡ mọi thứ `register` đã ghi. Khóa không có thì bỏ qua.
pub fn unregister(root: &str) {
    delete_tree(&format!("{root}\\{PROG_ID}"));
    delete_tree(&format!("{root}\\Applications\\ChefPDF.exe"));
    // Chỉ xóa giá trị của ta trong OpenWithProgids, không động đến mục của app khác.
    let path_w = wide(&format!("{root}\\.pdf\\OpenWithProgids"));
    let name_w = wide(PROG_ID);
    let mut key = 0isize;
    // SAFETY: như `set_string`.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, path_w.as_ptr(), 0, KEY_WRITE, &mut key) == 0 {
            RegDeleteValueW(key, name_w.as_ptr());
            RegCloseKey(key);
        }
    }
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
}

/// ProgID đã được đăng ký chưa.
#[cfg(test)]
pub fn is_registered(root: &str) -> bool {
    key_exists(&format!("{root}\\{PROG_ID}\\shell\\open\\command"))
}

/// Mở trang "Ứng dụng mặc định" của Windows để chủ dự án chọn Chef PDF làm mặc định cho `.pdf`.
pub fn open_default_apps_settings() {
    if let Err(error) = std::process::Command::new("explorer")
        .arg("ms-settings:defaultapps")
        .spawn()
    {
        crate::logging::info(&format!("không mở được cài đặt ứng dụng mặc định: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Khóa tạm riêng cho từng test, xóa khi xong, để không đụng đăng ký thật của máy.
    struct TempRoot(String);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            Self(format!(
                "Software\\ChefPDFTest\\{tag}-{}",
                std::process::id()
            ))
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            delete_tree(&self.0);
        }
    }

    #[test]
    fn register_creates_prog_id_and_open_with_entries_then_unregister_removes_them() {
        let root = TempRoot::new("assoc");
        let exe = Path::new("C:\\Chef PDF\\ChefPDF.exe");
        assert!(!is_registered(&root.0));
        register(exe, &root.0).expect("register");
        assert!(is_registered(&root.0));
        assert!(key_exists(&format!("{}\\.pdf\\OpenWithProgids", root.0)));
        assert!(key_exists(&format!(
            "{}\\Applications\\ChefPDF.exe\\shell\\open\\command",
            root.0
        )));
        // Gọi lại không lỗi.
        register(exe, &root.0).expect("register lần hai");
        unregister(&root.0);
        assert!(!is_registered(&root.0));
        assert!(!key_exists(&format!(
            "{}\\Applications\\ChefPDF.exe",
            root.0
        )));
    }

    #[test]
    fn unregister_on_missing_keys_is_a_no_op() {
        let root = TempRoot::new("missing");
        unregister(&root.0);
        assert!(!is_registered(&root.0));
    }
}
