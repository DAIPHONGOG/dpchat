---
description: Security, at-rest encryption, auto-updater integrity, GPL-3.0-only licensing, trademark, and anti-abuse rules.
---

# Security, Licensing & Community Rules

## 1. At-Rest Data Security
- Never write plaintext cookies, session tokens, or encryption keys to disk or logs.
- Use cross-platform **Envelope Encryption**: a single 32-byte master key in the OS Keyring (Secret Service / Windows Credential Manager / Apple Keychain) → HKDF-SHA256 → AES-256-GCM for session secrets + SQLCipher AES-256 for local message storage.
- Keep hidden-conversation PIN verification off the UI thread (Argon2id) and fail closed on invalid/missing state.

## 2. Auto-Updater Integrity (`src/system/updater.rs`)
- Allow downloads **strictly over HTTPS** from `https://github.com/todo-laterx/dpzalo/releases/` and GitHub's official release asset hosts.
- Verify `SHA-256` checksums on every downloaded package, and enforce `Ed25519` signature verification via `ring` whenever `DPZALO_UPDATER_PUBKEY` is embedded at build time.
- Perform atomic replacement only for user-writable installs (AppImage, portable binary, macOS `.app`); never attempt unprivileged writes to system package paths (`/usr/bin`, `/opt`, `/nix`).

## 3. Licensing, Trademark & Anti-Abuse
- All workspace crates are licensed under **`GPL-3.0-only`** (`LICENSE`). Preserve GPL-3.0 headers/metadata across all crates.
- Respect `TRADEMARK.md`: "DPZalo" and official icons are protected project marks; public forks with behavioral modifications must rebrand.
- **Tôn trọng quyền riêng tư & Giới hạn nền tảng:** Không triển khai hoặc tiếp nhận tính năng vượt thiết lập riêng tư của người dùng khác (tìm kiếm/khai thác tài khoản đã ẩn thông tin, gửi tin nhắn/lời mời kết bạn với người đã chặn tin nhắn hoặc chặn kết bạn, trích xuất dữ liệu không được cấp quyền) hay vượt qua cơ chế bảo vệ và rate-limit từ nền tảng.
- **Anti-Abuse:** Reject features or patches intended for bulk messaging, spam automation, or multi-account farming.
- **Independent disclaimer:** Always preserve clear disclosure that DPZalo is an independent community project not affiliated with VNG / Zalo.
