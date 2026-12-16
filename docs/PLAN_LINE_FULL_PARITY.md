# Kế hoạch rà soát tính năng LINE (Mobile ↔ PC) & Lộ trình hoàn thiện DPZalo

## Tóm tắt lộ trình 4 Pha
- **Pha A (`v2.0.0-beta.6`) — Hiển thị trực tiếp Ảnh, Video, Sticker, Avatar & Tên người gửi trong nhóm:**
  - Tự động tải/giải mã nền ảnh chat (cả E2EE lẫn thường) vào `data/platforms/line/media-cache/` và hiển thị trực tiếp `gpui::img` trong bong bóng chat, bấm mở ảnh gốc, lưu `.jpg`, chọn nhiều ảnh tải `.jpg` hàng loạt.
  - Hỗ trợ đầy đủ Video LINE (`ctype == 2`, E2EE & thường): giải mã `keyMaterial`, tải thumbnail `__ud-preview`, nút Phát `.mp4` và Lưu `.mp4`.
  - Hiển thị Sticker LINE PNG thật theo `STKID`, Avatar thật của liên hệ/nhóm và tự tra/cache tên người gửi trong nhóm (`line_contacts`).
- **Pha B (`v2.0.0-beta.7`) — Gửi Media E2EE & Tương tác tin nhắn:**
  - `uploadMediaByE2EE` (gửi ảnh/chụp màn hình/video/tệp mã hoá đầu cuối), nghe Voice `.m4a`, tải File E2EE, Reply, Reaction, Unsend, Forward, phân trang tin nhắn cũ, tìm kiếm cục bộ.
- **Pha C (`v2.0.0-beta.8`) — Album ảnh nâng cao, Kho Media & Danh bạ/Nhóm:**
  - Tải Video trong Album, tạo Album/thêm ảnh Album, Kho Media theo phòng chat, danh bạ bạn bè mở chat mới, xem thành viên nhóm, ghim/tắt thông báo.
- **Pha D (`v2.0.0-beta.9`) — Đa tài khoản LINE (PIN riêng) & Thông báo cuộc gọi (`CallService`):**
  - Đa tài khoản LINE tách biệt với mã PIN 6 số riêng, thông báo cuộc gọi đến/nhỡ và tạo/mở link phòng gọi nhóm.
