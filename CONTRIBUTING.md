# Đóng góp cho DPChat (`dpchat`)

Cảm ơn bạn đã quan tâm và muốn cải thiện DPChat. Mọi báo lỗi, góp ý trải nghiệm và Pull Request giúp ứng dụng nhanh, gọn và ổn định hơn đều rất được hoan nghênh.

## Quy trình nhanh trước khi gửi PR

1. Fork repo và tạo nhánh riêng từ nhánh chính cho từng thay đổi rõ ràng.
2. Đảm bảo toàn bộ cổng kiểm tra chạy xanh trên máy của bạn:

```bash
cargo check
cargo test
cargo test -p zalo-app
cargo clippy --bin dpchat -- -D clippy::correctness -D clippy::let_underscore_future
```

3. Mô tả ngắn gọn vấn đề, cách sửa và kết quả đã kiểm thử trong phần mô tả PR (nếu sửa giao diện, hãy đính kèm ảnh chụp trước/sau).

## Nguyên tắc kỹ thuật chung

- **Thuần Rust + GPUI:** không đưa Electron, WebView, GTK hay WebKitGTK quay lại dự án.
- **Giữ mượt giao diện:** mọi thao tác SQLite, mạng, đọc/ghi tệp lớn, giải mã media hoặc tải cập nhật phải chạy nền trên Tokio (`crate::app::spawn_bg`), không chặn luồng UI chính.
- **Sẵn sàng đa nền tảng:** các phụ thuộc hoặc syscall riêng của Linux/Windows/macOS phải được tách rõ bằng `#[cfg(target_os = "...")]` và `[target.'cfg(...)'.dependencies]` trong `Cargo.toml`.
- **An toàn dữ liệu:** không lưu secret/cookie dạng rõ trên đĩa; giữ nguyên kiểm tra HTTPS + SHA-256/Ed25519 của trình cập nhật.

## Quy chuẩn về Quyền riêng tư, Giới hạn nền tảng & Phạm vi không tiếp nhận

DPChat được xây dựng cho nhu cầu nhắn tin và làm việc hằng ngày của người dùng máy tính, chỉ tập trung tối ưu trải nghiệm và quản lý **dữ liệu hợp lệ của chính tài khoản đang đăng nhập**. Dự án tôn trọng tuyệt đối thiết lập quyền riêng tư của người dùng khác và các giới hạn an toàn từ phía nền tảng.

Các yêu cầu tính năng (Issue) hoặc Pull Request thuộc những nhóm sau sẽ **không được tiếp nhận** và sẽ bị đóng với nhãn `wontfix`:

1. **Vượt quyền riêng tư của người dùng khác:**
   - Tìm kiếm, dò quét hoặc khai thác tài khoản đã tắt/ẩn khả năng tìm kiếm qua số điện thoại hay thông tin cá nhân.
   - Nhắn tin, gọi điện hoặc gửi lời mời kết bạn vượt qua thiết lập chặn mà người nhận đã bật (chặn tin nhắn từ người lạ, chặn kết bạn, chặn người dùng).
   - Thu thập, trích xuất hoặc xem thông tin hồ sơ, nhật ký, thành viên nhóm vượt quá phạm vi mà người dùng khác và nền tảng cho phép.
2. **Vượt giới hạn nền tảng & Lạm dụng (Anti-Abuse):**
   - Vượt qua cơ chế kiểm soát, xác thực, rate-limit hoặc giới hạn an toàn tài khoản của máy chủ Zalo.
   - Gửi tin rác (spam), gửi tin nhắn hàng loạt (broadcast/seeding), kéo thành viên nhóm tự động, hoặc tự động hoá nuôi tài khoản hàng loạt.

## Giấy phép & Nhãn hiệu

Bằng việc gửi đóng góp, bạn đồng ý mã đóng góp của mình được phát hành theo giấy phép **GPL-3.0-only** ([LICENSE](LICENSE)) và tôn trọng chính sách nhãn hiệu tại [TRADEMARK.md](TRADEMARK.md).
