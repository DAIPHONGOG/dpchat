# Lộ trình Nâng cấp Lớn: DPChat v2.0 — Ứng dụng Chat Đa Nền Tảng

> Lưu trữ chính thức trong kho mã nguồn DPChat (`docs/ROADMAP_V2_MULTI_PLATFORM.md`).
> Thứ tự ưu tiên đã chốt: **1. Zalo (đã ổn định) → 2. LINE (triển khai trước) → 3. Facebook Messenger → 4. Hợp nhất trải nghiệm & mở rộng nền tảng khác**.

## 1. Mục tiêu
Biến **DPChat** thành phần mềm chat đa năng nội bộ trên Windows với các nguyên tắc cố định:
- **Portable 100%:** Toàn bộ dữ liệu đồng bộ nằm ngay trong `<thư_mục_cài>\data\` (`data\accounts\` cho Zalo, `data\platforms\line\` cho LINE, `data\platforms\messenger\` cho Messenger).
- **Bảo toàn tuyệt đối Zalo hiện có:** Không thay đổi schema hay đường dẫn dữ liệu Zalo đang chạy ổn định.
- **Đa tài khoản + Mã PIN 6 số riêng:** Áp dụng đồng nhất cho từng nền tảng.
- **Phát hành & tự cập nhật nội bộ:** Giữ nguyên hạ tầng NUC `192.168.5.200` (`https://khanhhuyen.store/dpchat/`).

## 2. Lộ trình tổng thể
1. **Giai đoạn 1 — Khung đa nền tảng & Tích hợp LINE (`v2.0.0-beta1`):**
   - Xem kế hoạch chi tiết tại `docs/PLAN_LINE_INTEGRATION.md`.
   - Thêm cụm chuyển nền tảng trên thanh `Rail` bên trái (`Zalo` · `LINE`, sẵn chỗ cho `Messenger`).
   - Xây dựng crate `crates/line-app` + CSDL SQLite riêng `data\platforms\line\`.
2. **Giai đoạn 2 — Tích hợp Facebook Messenger (`v2.0.0-beta2`):**
   - Nhúng Edge WebView2 native (Windows 10/11 sẵn có, không tăng dung lượng bộ cài) để hỗ trợ 100% E2EE, PIN khôi phục, gọi thoại/video và tránh checkpoint của Meta.
   - Tách profile Portable trong `data\platforms\messenger\<id>\`, gắn JS Bridge đọc số tin chưa đọc lên thanh Rail & thông báo Windows thống nhất.
3. **Giai đoạn 3 — Trải nghiệm Hợp nhất (`v2.0.0`):**
   - Thông báo Windows Toast gắn nhãn `[Zalo]`, `[LINE]`, `[Messenger]`, tổng số tin chưa đọc trên khay hệ thống.
   - Chia sẻ ảnh chụp màn hình / tệp xuyên suốt giữa các nền tảng, tối ưu RAM tự ngủ tab nền không hoạt động.
