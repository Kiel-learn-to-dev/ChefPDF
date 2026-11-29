// Sao chép thư viện PDFium cạnh executable để pdfium-render có thể nạp động.
// Nguồn: apps/native/third_party/pdfium/, tải bằng scripts/fetch-pdfium.mjs (build 8125).
// Không dùng DLL của pypdfium2 (build 8076): thiếu symbol. Không commit binary.
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=CHEF_PDFIUM_DLL");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // crates/chef-app -> apps/native là hai cấp trên.
    let native = manifest.join("..").join("..");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    // Tài nguyên được nhúng trên mọi hệ điều hành: `assets.rs` cần có cả khi chỉ kiểm biên dịch trên Linux.
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    embed_assets(&native.join("assets"), &out_dir);
    if target_os == "windows" && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Khung `Render` của viewer rất lớn ở bản debug; 1 MB mặc định của luồng chính không đủ.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    let library = match target_os.as_str() {
        "windows" => "pdfium.dll",
        "macos" => "libpdfium.dylib",
        _ => return,
    };
    let source = std::env::var("CHEF_PDFIUM_LIBRARY")
        .map(PathBuf::from)
        .unwrap_or_else(|_| native.join("third_party").join("pdfium").join(library));
    println!("cargo:rerun-if-changed={}", source.display());

    // OUT_DIR = target/<profile>/build/<pkg>-<hash>/out; ba cấp trên là target/<profile>.
    let profile_dir = out_dir
        .ancestors()
        .nth(3)
        .expect("không xác định được thư mục profile");

    if !Path::new(&source).exists() {
        println!(
            "cargo:warning=không thấy {library} tại {} (chạy: node scripts/fetch-pdfium.mjs)",
            source.display()
        );
        return;
    }
    let dest = profile_dir.join(library);
    std::fs::copy(&source, &dest).expect("sao chép pdfium.dll thất bại");
}

/// Nhúng mọi tệp trong `assets/` vào exe (TASKS_RUST R1.02). Sinh `OUT_DIR/assets.rs` gồm
/// danh sách `(đường dẫn tương đối có "/", bytes)`; `assets.rs` của chef-app đọc danh sách này.
fn embed_assets(root: &Path, out_dir: &Path) {
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(root, root, &mut files);
    files.sort();

    let mut src = String::from("pub static ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        println!("cargo:rerun-if-changed={}", abs.display());
        src.push_str(&format!(
            "    ({rel:?}, include_bytes!({:?})),\n",
            abs.display().to_string()
        ));
    }
    src.push_str("];\n");
    std::fs::write(out_dir.join("assets.rs"), src).expect("ghi assets.rs thất bại");
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = std::fs::read_dir(dir).expect("không đọc được thư mục assets");
    for entry in entries {
        let path = entry.expect("đọc mục assets thất bại").path();
        if path.is_dir() {
            collect(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .expect("tệp assets nằm ngoài thư mục gốc")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}
