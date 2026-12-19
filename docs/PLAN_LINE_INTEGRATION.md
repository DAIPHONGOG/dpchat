# Kế hoạch Chi tiết: Tích hợp LINE vào DPChat (Ưu tiên Pha 1)

## 1. Phạm vi & Mục tiêu
Đưa **LINE** hoạt động trực tiếp bên trong cửa sổ **DPChat** trên Windows với giao diện **Native GPUI** đồng bộ (chung cảm giác mượt mà, chung nút chụp ảnh màn hình, chung lưu ảnh `.jpg`, chung khoá PIN đa tài khoản và lưu dữ liệu Portable ngay trong `<thư_mục_cài>\data\platforms\line\`).

---

## 2. Kiến trúc tổng thể (Không ảnh hưởng Zalo)

```mermaid
flowchart LR
    Rail["Thanh Rail trái DPChat\n[Zalo]  [LINE]  (sẵn chỗ Messenger)"]
    Rail --> ZaloUI["Zalo Shell (giữ nguyên 100%)"]
    Rail --> LineUI["LINE Chat View (GPUI Native)"]
    LineUI --> LineApp["crates/line-app\n(HTTP/WS Client + line.db)"]
    LineApp --> Data["data/platforms/line/<account_id>/\nline.db · files/ · thumbs/ · session.json"]
    LineApp --> NUC["NUC 192.168.5.200\nLINE Bridge / Webhook Service"]
    NUC --> LineSrv["LINE Servers"]
```

---

## 3. Hai chế độ kết nối LINE (hỗ trợ kiến trúc cắm rút)

| Tiêu chí | Chế độ A: LINE Cá nhân (Personal) | Chế độ B: LINE Official Account (LINE OA) |
| :--- | :--- | :--- |
| **Mục đích** | Chat cá nhân, nhóm bạn bè/công việc hằng ngày | Chăm sóc khách hàng, kênh công ty/shop |
| **Cách kết nối** | **NUC LINE Bridge** chạy 24/7 trên NUC (`192.168.5.200`), giao tiếp bảo mật (Bearer token + WebSocket nội bộ) với `crates/line-app` | **LINE Messaging API chính thức** + Webhook nhận tin qua `https://khanhhuyen.store/line-hook/` trên NUC |
| **Đăng nhập** | Quét mã QR LINE ngay trên màn hình DPChat (có xác nhận mã PIN 6 số E2EE Letter Sealing lần đầu trên điện thoại) | Nhập Channel Access Token & Channel Secret trong DPChat (1 lần duy nhất) |
| **Tính năng** | Danh sách hội thoại 1-1 & nhóm, gửi/nhận tin nhắn chữ, ảnh (`.jpg`), tệp, sticker, tìm kiếm lịch sử SQLite | Nhận/trả lời tin nhắn khách hàng theo thời gian thực, gửi ảnh/tệp/sticker, gắn nhãn & trả lời nhanh |
| **Độ ổn định & bảo trì** | Đặt bridge trên NUC giúp cập nhật nhanh khi LINE đổi giao thức mà không cần build lại `dpchat.exe` | Chính chủ 100% từ LINE Developers, không bao giờ lo khoá tài khoản |

---

## 4. Kế hoạch triển khai chi tiết (4 bước kỹ thuật)

### Bước 1 — Khung chuyển nền tảng trên thanh Rail & AppStore
- **Tệp dự kiến:** `src/app/store.rs`, `src/ui/rail.rs`, `src/ui/mod.rs`, `src/ui/settings.rs`.
- Thêm `PlatformKind { Zalo, Line }` (sẵn mở rộng `Messenger`) vào `AppStore`.
- Thêm cụm biểu tượng chuyển nền tảng ở đầu thanh **Rail bên trái**:
  - Biểu tượng **Zalo** (badge số tin chưa đọc Zalo).
  - Biểu tượng **LINE** màu xanh lá đặc trưng `#06C755` (badge số tin chưa đọc LINE).
- Thêm công tắc bật/tắt nền tảng **LINE** trong Cài đặt.
- Giữ nguyên 100% toàn bộ màn hình, phím tắt và luồng dữ liệu khi đang ở tab **Zalo**.

### Bước 2 — Crate `crates/line-app` & CSDL Portable riêng
- **Tệp mới:** `crates/line-app/Cargo.toml`, `crates/line-app/src/{lib.rs, db.rs, client.rs, ws.rs, accounts.rs}`.
- Lưu dữ liệu độc lập tại `<thư_mục_cài>\data\platforms\line\`:
  - `accounts_index.json` (đa tài khoản LINE + hash mã PIN 6 số Argon2id giống Zalo).
  - `accounts\<uid>\line.db` (SQLite: `conversations`, `messages`, `contacts`, `local_files`, `settings`).
  - `accounts\<uid>\files\` & `thumbs\` (ảnh tự chuẩn hoá `.jpg` khi lưu về máy).
- Viết unit test đầy đủ cho `line.db` (lưu/đọc/chống trùng tin nhắn, đa tài khoản PIN, tìm kiếm hội thoại).

### Bước 3 — Dịch vụ NUC Bridge / Webhook cho LINE (`192.168.5.200`)
- Triển khai 1 service nhẹ độc lập trên NUC (systemd + reverse proxy Nginx nội bộ, bảo vệ bằng API key riêng):
  - **Nếu chọn Chế độ A (LINE cá nhân):** Service quản lý phiên đăng nhập QR LINE, giữ kết nối push realtime 24/7, đẩy sự kiện tin nhắn mới qua WebSocket về DPChat và nhận lệnh gửi tin/ảnh/file từ DPChat.
  - **Nếu chọn Chế độ B (LINE OA):** Endpoint HTTPS webhook trên `khanhhuyen.store` nhận sự kiện LINE Messaging API, lưu đệm chống mất tin khi tắt máy và đẩy realtime về DPChat.

### Bước 4 — Giao diện Chat LINE Native GPUI & Tích hợp hệ thống
- **Tệp dự kiến:** `src/ui/line_view.rs`, `src/app/line_actions.rs`, `src/system/notification.rs`, `src/system/tray.rs`.
- Màn hình đăng nhập QR / cấu hình kết nối LINE ngay trong tab LINE.
- Giao diện 2 cột gọn nhẹ (Danh sách hội thoại LINE + Khung chat + Khung soạn tin tái sử dụng nút **Chụp ảnh màn hình** và **Gửi ảnh/tệp** của DPChat).
- Gộp thông báo Windows Toast gắn nhãn **`[LINE]`** (bấm thông báo tự chuyển sang tab LINE & mở đúng hội thoại) và cộng dồn số tin chưa đọc lên icon khay hệ thống (Tray).
- Đóng gói & phát hành mốc **`v2.0.0-beta1`** qua `scripts\build-local.ps1 -Publish` lên `F:\DPChat`, NUC và GitHub.

---

## 5. Điểm cần chốt trước khi viết code Bước 1–4
1. Bạn muốn triển khai **Chế độ A (LINE cá nhân — quét QR)**, **Chế độ B (LINE Official Account)**, hay **cả hai**?
2. Bạn cho phép mình triển khai service cầu nối LINE nhẹ chạy nền trên **NUC (`192.168.5.200`)** chứ?
