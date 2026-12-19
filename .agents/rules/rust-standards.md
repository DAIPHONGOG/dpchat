---
description: Quy chuẩn lập trình Rust, Async Tokio và An toàn bộ nhớ/FFI áp dụng các skill rust-skills, rust-async-patterns và memory-safety-patterns cho DPChat.
globs:
  - "**/*.rs"
  - "**/Cargo.toml"
---

# Quy Chuẩn Rust, Async & An Toàn Bộ Nhớ (DPChat)

Mỗi khi viết mới, sửa lỗi, tái cấu trúc hoặc rà soát mã nguồn Rust (`.rs`) và `Cargo.toml` trong `dpchat`, bắt buộc áp dụng đồng bộ 3 skill đã cài:
- **`rust-skills`** (`C:\Users\DAIPHONG\.gemini\config\skills\rust-skills\SKILL.md`)
- **`rust-async-patterns`** (`C:\Users\DAIPHONG\.gemini\config\skills\rust-async-patterns\SKILL.md`)
- **`memory-safety-patterns`** (`C:\Users\DAIPHONG\.gemini\config\skills\memory-safety-patterns\SKILL.md`)
- *(Chỉ kích hoạt **`os-input-kvm`** khi làm việc trực tiếp với global input hook/emulation bàn phím-chuột như `SetWindowsHookExW`, `SendInput`, `libei`/`uinput`, `CGEventTap`.)*

## 1. An toàn `unsafe` & FFI (CRITICAL — `unsafe-*` & RAII)
- **Mọi khối `unsafe { ... }` bắt buộc có chú thích `// SAFETY:`** ngay phía trên nêu rõ bất biến về con trỏ, handle HĐH, căn chỉnh bộ nhớ và vòng đời. Mọi `unsafe fn` phải có mục doc `# Safety`.
- **Thu nhỏ phạm vi `unsafe` (`unsafe-minimize-scope`):** Chỉ bọc đúng thao tác FFI/raw pointer thật sự cần `unsafe`; không gom logic Rust an toàn xung quanh vào cùng khối `unsafe`.
- **Quản lý tài nguyên HĐH bằng RAII:** Mọi handle Win32/GDI/COM (`HDC`, `HBITMAP`, `HICON`, `HANDLE`, `HWND`, `HFONT`), tài nguyên FFmpeg (`AVCodecContext`, `AVFrame`, `AVPacket`, `SwsContext`) hoặc tài nguyên macOS/Linux phải được giải phóng chắc chắn trên mọi nhánh thoát (ưu tiên wrapper struct cài `Drop`).
- **Cô lập kiểu raw của HĐH:** Không để kiểu FFI thô (`HWND`, `HANDLE`, `*mut c_void`, `RawFd`) rò rỉ ra ngoài `src/system/` hoặc lớp wrapper media.

## 2. Xử lý lỗi không panic ở Production (`err-no-unwrap-prod`)
- **Không dùng `.unwrap()` trên đường dẫn production** (mạng, SQLite, tệp tin, parse JSON/proto, giải mã media, dữ liệu từ người dùng hoặc máy chủ).
- Thay bằng toán tử `?`, `anyhow::Context`, `match`/`if let`, `unwrap_or` / `unwrap_or_default`, hoặc chỉ dùng `.expect("lý do bất biến rõ ràng")` cho các bất biến biên dịch/hệ thống thực sự không thể sai (ví dụ regex hằng số đã kiểm chứng).
- `.unwrap()` chỉ chấp nhận trong `#[cfg(test)]` hoặc tệp kiểm thử `tests/`.

## 3. Lập trình bất đồng bộ Tokio & Đồng thời (`async-*`, `conc-*`)
- **Không giữ `std::sync::MutexGuard` / `RwLockGuard` qua điểm `.await` (`async-no-lock-await`):** Khóa ngắn, sao chép/di chuyển dữ liệu cần thiết, thả guard trước khi `.await`.
- **Không chạy tác vụ chặn (`std::thread::sleep`, SQLite nặng, mã hóa Argon2id, giải mã ảnh/video) trên luồng UI GPUI hoặc trực tiếp trên Tokio worker mà không dùng `spawn_blocking` / luồng riêng.**
- Ưu tiên channel có giới hạn (`bounded`) hoặc cơ chế triệt tiêu backpressure thay vì hàng đợi phình vô hạn; luôn có tín hiệu hủy/dừng sạch (`CancellationToken` / drop channel) khi chuyển tài khoản hoặc thoát ứng dụng.

## 4. Ownership & Hiệu năng (`own-*`, `mem-*`)
- Ưu tiên nhận `&str`, `&[T]`, `&Path` ở tham số hàm thay vì `&String`, `&Vec<T>`, `&PathBuf`.
- Dùng `with_capacity`, `SmallVec`, `Arc` (clone handle, không clone dữ liệu lớn) và tránh cấp phát lặp lại trong vòng lặp render/media nóng.
