# Kiểm tra lại sau điều trị — Chef PDF (vỏ Rust + GPUI)

**Kết luận:** Đã chuyển giao diện từ bộ khung Electron đang dựng dở sang phong cách **Monochrome + màu nhấn thương hiệu `#e5533d`** (thay thế D72, ghi nhận trong `.unslop-anything/chart.md`), đồng thời khắc phục các lỗi chặn thao tác và lỗi hiển thị ở Start, Viewer và hộp thoại.

- **So với lần khám trước (`2026-12-09-2232-toan-bo-giao-dien.md`):**
  - Trước: `8/24` (Đường đi tác vụ 1, Sự thật 1, Hợp nền tảng 2, Trạng thái 2, Truy cập 1, Bản sắc 1).
  - Sau (đánh giá theo mã nguồn + kiểm thử đơn vị; chưa chụp ảnh màn hình sau sửa): giải quyết trực tiếp 10/12 phát hiện (Start mở khóa đủ 7 ô và dùng icon Lucide + logo `#e5533d`; ô tìm kiếm không bị bóp còn 0; bỏ toàn bộ nút bấm xoay vòng kiểu debug và mã hex thô; thanh công cụ phân 4 nhóm bằng vạch hairline + `Variant::Ghost`; `ToggleGroup` hiện nhãn; thanh trạng thái có `‹ Trang X / Y ›` + icon đọc ban đêm; tiêu đề watermark và số mặc định ở `SchemaForm` gọn hơn).

## Đã sửa (theo thứ tự ưu tiên)

1. **Token & Bản sắc (`apps/ui/src/app/styles/tokens.css` → `apps/native/crates/chef-theme/src/generated.rs`):**
   - Áp hệ màu trung tính Monochrome (sáng `#FFFFFF` / `#F7F7F8` / `#E5E5E7`; tối `#0F1012` / `#17181C` / `#27282E`), thu gọn bo góc (`--radius-md: 6px`, `--radius-lg: 8px`, `--radius-xl: 10px`).
   - Thay accent xanh mặc định `#2f6be4` sang đỏ-cam thương hiệu `#e5533d` (`#d4442f` / `#b83320` ở nền sáng; `#f05a43` / `#ff8570` ở nền tối).
2. **Màn hình Start (`apps/native/crates/chef-app/src/start.rs`, `tabs_host.rs`, `viewer.rs`):**
   - Mở khóa toàn bộ 7 ô (Mở PDF, Ghép file, Tách file, Chuyển thành bản scan, Ký số, Đóng dấu, Nén) nối qua `DocumentHost::launch_start_task` → `Viewer::open_start_tool` (nếu chưa có tài liệu thì mở hộp thoại chọn PDF rồi mở công cụ tương ứng).
   - Thay chữ `"C"` nền xanh bằng logo `#e5533d` + icon `icons/file-text.svg`; thay toàn bộ ký tự Unicode (`＋ ⇄ ✂ ▤ ✓ ▣ ⇣`) và ô vuông pastel bằng icon Lucide 18 px; bỏ màu tím `0x7c4dff`; cắt gọn mô tả thẻ quy trình; bỏ `.to_uppercase()` ở tiêu đề mục; thay ô `"PDF"` hồng/xanh ở danh sách gần đây bằng icon tài liệu đơn sắc.
3. **Thanh công cụ Viewer & Popover Vẽ (`apps/native/crates/chef-app/src/viewer.rs`):**
   - Giảm `TOOLBAR_COLLAPSE_W` từ `2200.0` xuống `1180.0` để các nút thu phóng/xoay vẫn hiện ở cỡ 1269×786.
   - Đảm bảo ô tìm kiếm luôn có độ rộng tối thiểu (`176..240 px`, `flex_none`), mở rộng ô nhập % thu phóng lên `76 px` kèm nút `−` / `+`.
   - Bỏ các nút bấm xoay vòng (`Vẽ: Tắt`, `Màu #E53935`, `Nét 2`) và nhãn trạng thái kiểu debug (`Chọn đối tượng: Tắt`): thay bằng nút bật `Chọn`, nút `Vẽ` kèm chấm màu nhỏ (không lộ mã hex) mở popover `draw_popover` để chọn 6 công cụ, 5 bảng màu tròn có tooltip, và 4 cỡ nét (`1 px`–`6 px`).
   - Chuẩn hóa nút thanh công cụ về `Variant::Ghost` + vạch ngăn hairline `1 px` chia 4 nhóm (Lịch sử & Tệp, Thu phóng & Chế độ xem, Chỉnh sửa & Chú thích, Tìm kiếm & Xem thêm) kèm icon Lucide.
4. **Nhãn `ToggleGroup` (`apps/native/crates/chef-ui/src/choice.rs`, `overlay_dialogs.rs`):**
   - `ToggleGroup::render` hiện vẽ nhãn hiển thị phía trên nhóm nút khi `name` khác rỗng; bỏ nhãn trùng ở `overlay_dialogs.rs`.
5. **Thanh trạng thái & Hộp thoại Schema (`viewer.rs`, `vi.json`, `schema_form.rs`):**
   - Thêm nút `‹` / `›` quanh `Trang X / Y` để chuyển trang từ thanh trạng thái; thêm icon mặt trăng/mặt trời cho `Đọc ban đêm` và vạch ngăn trước loại tài liệu.
   - Việt hóa `opDialog.overlay_watermark.title` thành `"Đóng dấu mờ (Watermark)"` và bỏ `.0` thừa cho số nguyên mặc định trong `SchemaForm`.

## Tự kiểm tra (`treatment.md`)

1. **Che logo:** Start và Viewer mang đúng cặp màu Monochrome + `#e5533d`, bỏ hoàn toàn ô pastel cầu vồng và nút xoay vòng debug, bám chặt ngữ cảnh đọc/xử lý PDF tiếng Việt.
2. **Thử nghiệm hàng xóm:** Việc giữ đường nhấn `#e5533d` gắn duy nhất với logo, hành động chính, và trạng thái công cụ đang bật (kết hợp bố cục Start không còn hộp icon màu) giúp phân biệt rõ với mẫu dashboard trắng-xám-xanh mặc định.
3. **Đếm khung viền (containers):** Đã bỏ các ô vuông bo góc màu nhạt trên 7 thẻ Start, bỏ nền tô hồng/xanh ở danh sách gần đây, và thay viền `Secondary` rải rác trên thanh công cụ bằng `Ghost` + vạch ngăn hairline.
4. **Đếm màu:** Mọi màu nổi trên Start và Viewer đều mang nghĩa (chỉ thị thương hiệu `#e5533d`, trạng thái công cụ đang bật, hoặc swatch màu mực vẽ trong popover).
5. **Chấm màu & huy hiệu:** Chấm màu cạnh nút `Vẽ` hiển thị đúng màu mực hiện chọn, đi kèm tên công cụ bằng chữ; không có chấm trang trí vô nghĩa.
6. **Tìm đường đi tác vụ:** Ô tìm kiếm luôn hiện ở cửa sổ thường; 6 tác vụ chính ở Start không còn bị khóa giả; đổi công cụ vẽ chỉ cần 1 lần mở popover.
7. **Bộ dò tự động (`detect.js`):** Không áp dụng cho Rust/GPUI (như đã ghi ở lần khám trước).
8. **Góc nhìn mới (subagent):** Chưa chạy do phiên này chưa chụp lại ảnh màn hình runtime.
9. **Chưa kiểm tra:**
   - Ảnh chụp màn hình thực tế sau sửa (sáng/tối, Start, Viewer, Mẫu chữ ký, hộp thoại Watermark) và kiểm tra zoom 200% / cửa sổ hẹp 800 px.
   - Hiệu năng runtime (cuộn trang, tải PDF, độ trễ vẽ).
   - Trình đọc màn hình (GPUI chưa có cây trợ năng).
   - Chi tiết bên trong các hộp thoại viết tay khác (ngoài nhãn `ToggleGroup` và tiêu đề Watermark).

## Kiểm thử đã chạy

- `node scripts/gen-native-theme.mjs` — sinh lại `generated.rs` (126 khai báo).
- `node scripts/gen-native-i18n-golden.mjs` — sinh lại 34.238 test case chuẩn i18next.
- `cargo test --manifest-path D:\ChefPDF\apps\native\Cargo.toml -p chef-theme -p chef-ui -p chef-app`:
  - `chef-app`: 667 passed, 0 failed.
  - `chef-ui`: 89 passed, 0 failed.
  - `chef-theme` & doc-tests: pass (0 failed).
