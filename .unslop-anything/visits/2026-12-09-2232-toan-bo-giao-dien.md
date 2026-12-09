# Chẩn đoán của Dr. Unslopovich — Chef PDF (vỏ Rust + GPUI)

**Kết luận:** Không phải "thiết kế AI" — mà là một bộ khung đang dựng dở được mặc bộ token của Electron. Phần nhìn ra AI nằm ở chỗ thiếu: thiếu ribbon, thiếu icon, thiếu logo, và nhiều nút ghi trạng thái kiểu màn hình debug.

- **Stack:** Ứng dụng desktop Windows, Rust + GPUI. Theme sinh từ `apps/ui/src/app/styles/tokens.css` (D72: giữ hình ảnh y hệt Electron 1.3).
- **Đã xem:**
  - Ảnh chụp mới (DPR 1,75): Start (1184×860, sáng và tối), viewer với `sample.pdf` (1269×786, sáng và tối).
  - Ảnh có sẵn: 76 hộp thoại schema trong `R5.gallery` (2026-12-02), hộp thoại Mẫu chữ ký (chụp trong phiên này).
  - Ảnh tham chiếu Electron trong `ui-audit-light`: `start`, `main_view`, `main_sign`, `dialog_compress`.
  - Mã: `start.rs`, thanh công cụ trong `viewer.rs`, `chef-ui/button.rs`, `chef-ui/choice.rs`.
  - Ảnh nằm ở `D:\ChefPDF-visual-captures\unslop-2026-12-09`.
- **Điểm:** 8/24 — Hồi sức tích cực (thang 0–10)

| Tiêu chí | Điểm | Lý do chính |
|---|---|---|
| Đường đi tác vụ | 1 | Ô tìm kiếm bị đẩy ra khỏi cửa sổ. Thu phóng và chế độ trang luôn nằm trong "⋯". Sáu ô ở Start bị khóa. |
| Sự thật | 1 | Start ghi "Chưa có trong phiên bản này" cho Ghép, Tách, Ký, Nén, dù các tính năng này đã chạy được. |
| Hợp nền tảng | 2 | Giữ khung Windows. Thiếu ribbon và thanh lệnh. Thanh công cụ là một hàng chữ. |
| Trạng thái | 2 | Có trạng thái rỗng (danh sách gần đây) và trạng thái vô hiệu. Trạng thái lỗi và đang tải chưa xem hết. |
| Truy cập | 1 | GPUI chưa có cây trợ năng. Nhóm lựa chọn không có nhãn hiển thị. Nút vô hiệu mờ 50%. |
| Bản sắc | 1 | Logo là chữ "C" xanh. Ký tự Unicode thay icon. Ô vuông tô màu nhạt. Tiêu đề chữ hoa. Form tự sinh. |

- **Hiệu năng:** Chưa đo.

## Nghiêm trọng

1. **Start nói sai về tính năng của app.**
   - `apps/native/crates/chef-app/src/start.rs:34-81`: sáu ô (Ghép, Tách, Chuyển thành bản scan, Ký số, Đóng dấu, Nén) đặt cứng `enabled: false` và hiện "Chưa có trong phiên bản này".
   - Thực tế các tính năng này đã có:
     - hộp thoại riêng: `merge.rs`, `split.rs`;
     - Nén, Chuyển scan, Đóng dấu: `custom_dialogs.rs:144-288`;
     - lệnh "sign.document" trong bảng lệnh: `commands.rs:567`.
   - Đây là màn hình đầu tiên. Nó nói với người dùng rằng app gần như chưa làm được gì: 6/7 ô xám, viền đứt, tiêu đề mờ. Ảnh sáng và tối giống nhau.
   - Electron có 10 ô, không ô nào bị khóa.

2. **Ô tìm kiếm biến mất khỏi viewer ở cỡ cửa sổ bình thường.**
   - `viewer.rs:9993-10391`: thanh công cụ có `overflow_hidden`. Khoảng 15 nút chữ được đặt `flex_none`. Ô tìm kiếm là `div().flex_1()` nằm sau cùng nên bị bóp còn 0.
   - Ảnh mới `native_view_light_1269x786.png`: thanh công cụ dừng ở "Xoay trang đầu", không có ô tìm kiếm.
   - Ctrl+F vẫn được gắn (`viewer.rs:132`), nên tìm kiếm vẫn mở được bằng phím. Lỗi là không có lối vào nhìn thấy được. Tôi chưa thử ô tìm kiếm hiện ra thế nào sau khi bấm Ctrl+F.
   - `TOOLBAR_COLLAPSE_W = 2200.0` (`viewer.rs:7630`): dưới 2200 px logic, các nút Vừa rộng, Vừa trang, Xoay, Liên tục, Hai trang, Sách, Trình chiếu đều bị dồn vào "⋯". Nghĩa là gần như luôn luôn bị dồn.
   - Ô thu phóng 64 px (`viewer.rs:10078`) chỉ còn hiện ký tự "%".

3. **Các nút "bấm để xoay vòng" thay cho bộ chọn, và nhãn ghi giá trị thô.**
   - `viewer.rs:10221-10274`: nút ghi "Vẽ: Tắt" xoay vòng qua 6 công cụ, nút "Màu #E53935" xoay vòng qua các màu, nút "Nét 2" xoay vòng qua các cỡ nét.
   - Muốn tới Mũi tên phải bấm 3 lần, và không biết trước thứ tự.
   - Mã hex là dữ liệu nội bộ, không phải nhãn.
   - "Chọn đối tượng: Tắt" cũng theo kiểu nhãn trạng thái của bảng debug.
   - Đây là cảm giác "AI dựng tạm" rõ nhất trong toàn app.

## Đáng chú ý

4. **Không có thứ bậc trên thanh công cụ.**
   - Nút mặc định là `Variant::Secondary`, có viền (`chef-ui/src/button.rs:347`). Nút bật/tắt là Ghost, không viền (`viewer.rs:10202`, `10237`, `10312`).
   - Kết quả là viền xuất hiện ngẫu nhiên: Màu, Nét, Ghi chú, Liên kết, Xoay có viền. Vẽ, Thêm ảnh, Lớp thì không.
   - Không có nhóm và không có vạch ngăn.
   - Chỉ một nút có icon: Biểu mẫu PDF (`viewer.rs:10352`).
   - Electron có ribbon 8 tab, hàng icon Lucide có vạch nhóm, và bộ thu phóng −/91%/+.

5. **Hộp thoại tự sinh từ schema trông như form quản trị.** Ví dụ hộp thoại Watermark (`op_overlay.watermark_light.png`, ảnh chụp ngày 2026-12-02, có thể đã cũ):
   - Mọi trường là ô nhập rộng hết khung, xếp dọc.
   - Tiêu đề tiếng Anh "Watermark".
   - Giá trị nội bộ lộ ra: "BeVietnamPro", "60.0".
   - Đường dẫn ảnh là ô chữ thay cho nút chọn file.
   - Nút "Chọn... file" đứng một mình phía trên ô "Trang".
   - Hộp Nén của Electron gom các trường lại, có gợi ý dưới ô và có mục "Nâng cao".

6. **Logo bị thay bằng chữ "C" trong ô xanh nhạt.**
   - `start.rs:389-400`.
   - tokens.css định nghĩa màu thương hiệu `#e5533d` chỉ dành cho logo. Electron dùng icon tài liệu màu cam.
   - Chữ cái trong ô vuông bo góc là mẫu mặc định của app tự sinh.

7. **Ký tự Unicode thay cho icon ở Start.**
   - `start.rs:30-78`: "＋ ⇄ ✂ ▤ ✓ ▣ ⇣" đặt trong ô màu.
   - "✂" hiện thành emoji kéo đỏ (ảnh Start), lệch hẳn tông.
   - Dự án đã có 153 icon Lucide được nhúng.

8. **Nhóm lựa chọn không có nhãn hiển thị.**
   - `chef-ui/src/choice.rs:457`: `ToggleGroup` chỉ đưa `name` vào `a11y::register`, không vẽ nó thành chữ.
   - Trong Mẫu chữ ký, các hàng màu chữ, màu viền, màu dấu ✓ và nền trông y hệt nhau. Người dùng phải đoán hàng nào chỉnh cái gì.
   - GPUI chưa có cây trợ năng nên aria-label cũng không đọc được.

9. **Thẻ quy trình mẫu là khối chữ dài.**
   - `start.rs:298-337`: mô tả không cắt bớt, có thẻ dài 9 dòng.
   - Màu khi kéo thả là `0x7c4dff` (tím, `start.rs:320`), nằm ngoài bảng token.

## Nhỏ

10. **Ô nhãn "PDF" ở danh sách gần đây dùng màu lạc tông.** `start.rs:247-248`: ở chế độ sáng, nền hồng `#fce8ec` đi với chữ xanh `#2f6be4`.

11. **Thanh trạng thái có nhãn khó hiểu.** "Có chữ" và "Hỗn hợp: có chữ và scan" nằm cạnh nút "Đọc ban đêm" mà không có giải thích. Thiếu bộ điều hướng trang ‹ 1 / 4 › mà Electron có.

12. **Tiêu đề mục viết hoa toàn bộ.** `start.rs:490-496`: "VIỆC THƯỜNG LÀM", "QUY TRÌNH MẪU". Đây là lối của Electron (giữ theo D72), nhưng cũng là một dấu hiệu "mặc định".

## Hỏi trước

- **Bảng màu và token** (nền xám nhạt, viền xám 1 px, một màu nhấn xanh, bo góc đều) là đúng lối "mặc định đẹp" của app tự sinh. Nhưng đây là thiết kế Electron đã chốt (D72).
  - Muốn đổi bản sắc thì phải có quyết định mới thay D72. Tôi không tự đổi.
  - Ghi nhận thêm: khi so cạnh nhau, bản Electron **không** trông như AI làm. Gần như mọi dấu hiệu ở trên đến từ chỗ bản Rust chưa đạt parity.
  - Đây là món nợ parity đã biết. TASKS_RUST ghi ngày 2026-11-22 (R2.32) rằng bản Rust thiếu ribbon, thiếu hàng icon thanh bên, thiếu panel thuộc tính, và thanh trạng thái khác Electron.
- **Thứ tự sửa:** làm cho đúng parity (ribbon, icon, logo, thanh trạng thái) hay thiết kế lại theo hướng khác? Việc này chủ dự án quyết.

## Miễn trừ

- Khung cửa sổ Windows mặc định: giữ theo D72.

## Đáng giữ

- Typography Be Vietnam Pro, cỡ chữ đọc tốt ở DPR 1,75.
- Vòng focus hai lớp (`button.rs:159-163`) và chuyển màu hover mượt.
- Chế độ tối giữ trang PDF trắng, có nút "Đọc ban đêm" riêng. Đúng cho app đọc tài liệu.
- Trạng thái rỗng ở danh sách gần đây có lời gợi ý và nút mở file.
- Khung hộp thoại (tiêu đề, mô tả, chân có Hủy và nút chính, "Lưu thành bước quy trình") khớp Electron.

## Chưa kiểm tra

- Bộ dò tự động: `detect.js` không đọc Rust. Nó chỉ quét được 1 tệp, nên kết quả "không có phát hiện" không có giá trị.
- Hiệu năng (cuộn, tải trang, gõ chữ): chưa đo.
- Phóng to chữ hoặc 200%, cửa sổ hẹp 800 px: chưa chụp lần này.
- Trình đọc màn hình: GPUI chưa có cây trợ năng, nên không thể kiểm.
- Sidebar Lưới, Mục lục, bảng Công việc, bảng lệnh, menu "⋯", menu chuột phải: chưa chụp.
- Chế độ tối của các hộp thoại schema: chưa xem lần này.
